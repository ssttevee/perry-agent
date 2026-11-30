//! Tests of snapshots, bundles and the merge of results with real git repositories.
//! The tests set their own git identity and ignore the global git config.

use std::path::Path;
use std::process::Command;

use perry_runner::snapshot::{Repo, SyncRules, Verdict};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn init() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    dir
}

fn committed() -> TempDir {
    let dir = init();
    write(dir.path(), ".gitignore", "target/\n.env\n*.log\n");
    write(dir.path(), "a.txt", "one\n");
    write(dir.path(), "b.txt", "two\n");
    write(dir.path(), "src/main.rs", "fn main() {}\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "first"]);
    dir
}

fn no_rules(dir: &Path) -> SyncRules {
    SyncRules::load(dir, &[], &[]).unwrap()
}

fn files_of(dir: &Path, commit: &str) -> Vec<String> {
    git(dir, &["ls-tree", "-r", "--name-only", commit])
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_snapshot_has_tracked_and_untracked_files_and_no_ignored_ones() {
    let dir = committed();
    let p = dir.path();
    write(p, "a.txt", "changed\n");
    write(p, "new.txt", "new\n");
    write(p, "target/out.o", "x");
    write(p, ".env", "SECRET=1\n");
    std::fs::remove_file(p.join("b.txt")).unwrap();
    // A staged file stays staged, and the index stays as it is.
    write(p, "staged.txt", "s\n");
    git(p, &["add", "staged.txt"]);
    let head = git(p, &["rev-parse", "HEAD"]);
    let status = git(p, &["status", "--porcelain"]);
    let index = std::fs::read(p.join(".git/index")).unwrap();

    let repo = Repo::open(p).await.unwrap();
    let snap = repo.snapshot("s1", &no_rules(p)).await.unwrap();

    assert_eq!(snap.head.as_deref(), Some(head.as_str()));
    assert_eq!(snap.ref_name, "refs/perry/snapshots/s1/1");
    assert!(!snap.reused);
    assert!(snap.forced.is_empty());
    let files = files_of(p, &snap.commit);
    assert_eq!(
        files,
        [
            ".gitignore",
            "a.txt",
            "new.txt",
            "src/main.rs",
            "staged.txt"
        ]
    );
    assert_eq!(
        git(p, &["show", &format!("{}:a.txt", snap.commit)]),
        "changed"
    );
    assert_eq!(git(p, &["rev-parse", &format!("{}^", snap.commit)]), head);
    // The branch, HEAD, the index and the worktree are not changed.
    assert_eq!(git(p, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(p, &["status", "--porcelain"]), status);
    assert_eq!(std::fs::read(p.join(".git/index")).unwrap(), index);
    assert!(p.join(".env").exists());
    // No temporary file stays.
    let leftovers: Vec<_> = std::fs::read_dir(p.join(".git"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("perry-"))
        .collect();
    assert!(leftovers.is_empty());
}

#[tokio::test]
async fn an_empty_repository_gives_a_snapshot_with_no_parent() {
    let dir = init();
    write(dir.path(), "a.txt", "one\n");
    let repo = Repo::open(dir.path()).await.unwrap();
    let snap = repo.snapshot("s", &no_rules(dir.path())).await.unwrap();
    assert_eq!(snap.head, None);
    assert_eq!(files_of(dir.path(), &snap.commit), ["a.txt"]);
    assert_eq!(
        git(dir.path(), &["rev-list", "--parents", "-n1", &snap.commit]),
        snap.commit
    );
}

#[tokio::test]
async fn forced_files_and_the_rules_of_the_call() {
    let dir = committed();
    let p = dir.path();
    write(p, ".env", "SECRET=1\n");
    write(p, "target/big.bin", "binary");
    write(p, "debug.log", "log");
    let repo = Repo::open(p).await.unwrap();

    // `include` adds an ignored file as a forced file, not as a file of the commit.
    let rules = SyncRules::load(p, &[".env".into()], &[]).unwrap();
    let snap = repo.snapshot("s", &rules).await.unwrap();
    assert_eq!(snap.forced.len(), 1);
    assert_eq!(snap.forced[0].path, ".env");
    assert!(!files_of(p, &snap.commit).contains(&".env".to_owned()));

    // `.perry/sync.toml` adds rules, and the call wins over it.
    write(
        p,
        ".perry/sync.toml",
        "include = [\"*.log\", \".env\"]\nexclude = [\"src/\"]\n",
    );
    let rules = SyncRules::load(p, &[], &["debug.log".into()]).unwrap();
    assert_eq!(rules.verdict("src/main.rs"), Verdict::Exclude);
    let snap = repo.snapshot("s", &rules).await.unwrap();
    let forced: Vec<_> = snap.forced.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(forced, [".env"], "debug.log is excluded by the call");
    let files = files_of(p, &snap.commit);
    assert!(!files.iter().any(|f| f.starts_with("src/")), "{files:?}");
    assert!(files.contains(&".perry/sync.toml".to_owned()));

    // `exclude` also removes a tracked file.
    let rules = SyncRules::load(p, &[], &["a.txt".into()]).unwrap();
    let snap = repo.snapshot("t", &rules).await.unwrap();
    assert!(!files_of(p, &snap.commit).contains(&"a.txt".to_owned()));
}

#[tokio::test]
async fn too_many_forced_bytes_fail_with_a_clear_error() {
    let dir = committed();
    let p = dir.path();
    std::fs::write(p.join("big.log"), vec![b'x'; 11 * 1024 * 1024]).unwrap();
    let repo = Repo::open(p).await.unwrap();
    let rules = SyncRules::load(p, &["*.log".into()], &[]).unwrap();
    let err = repo.snapshot("s", &rules).await.unwrap_err().to_string();
    assert!(err.contains("10 MiB"), "{err}");
}

#[tokio::test]
async fn a_bad_sync_file_is_an_error() {
    let dir = committed();
    write(dir.path(), ".perry/sync.toml", "include = 3\n");
    let err = SyncRules::load(dir.path(), &[], &[])
        .unwrap_err()
        .to_string();
    assert!(err.contains("sync.toml"), "{err}");
}

#[tokio::test]
async fn an_unchanged_worktree_reuses_the_snapshot_and_old_refs_go() {
    let dir = committed();
    let p = dir.path();
    let repo = Repo::open(p).await.unwrap();
    let first = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let again = repo.snapshot("s", &no_rules(p)).await.unwrap();
    assert!(again.reused);
    assert_eq!(again.commit, first.commit);
    for i in 0..24 {
        write(p, "a.txt", &format!("v{i}\n"));
        repo.snapshot("s", &no_rules(p)).await.unwrap();
    }
    let refs = git(
        p,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/perry/snapshots/s/",
        ],
    );
    assert_eq!(refs.lines().count(), 20);
    assert!(refs.lines().any(|r| r.ends_with("/25")), "{refs}");
    assert!(!refs.lines().any(|r| r.ends_with("/1")));
}

#[tokio::test]
async fn bundles_are_full_or_incremental() {
    let dir = committed();
    let p = dir.path();
    let repo = Repo::open(p).await.unwrap();
    let first = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let full = repo.bundle(&first, None).await.unwrap().unwrap();
    // A clone of the full bundle has the snapshot.
    let other = TempDir::new().unwrap();
    git(other.path(), &["init", "-q"]);
    std::fs::write(other.path().join("full.bundle"), &full).unwrap();
    git(other.path(), &["bundle", "unbundle", "full.bundle"]);
    git(
        other.path(),
        &["cat-file", "-e", &format!("{}^{{commit}}", first.commit)],
    );

    // The executor has acknowledged the first snapshot. The next bundle is small.
    assert_eq!(
        repo.bundle(&first, Some(&first.commit)).await.unwrap(),
        None
    );
    write(p, "a.txt", "changed\n");
    let second = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let small = repo
        .bundle(&second, Some(&first.commit))
        .await
        .unwrap()
        .unwrap();
    assert!(small.len() < full.len(), "{} < {}", small.len(), full.len());
    std::fs::write(other.path().join("small.bundle"), &small).unwrap();
    git(other.path(), &["bundle", "unbundle", "small.bundle"]);
    git(
        other.path(),
        &["cat-file", "-e", &format!("{}^{{commit}}", second.commit)],
    );
    assert!(repo.has_commit(&first.commit).await);
    assert!(!repo.has_commit(&"1".repeat(40)).await);
}

/// The executor side of a result: a clone of the snapshot, a change and a commit as a child
/// of the snapshot. Returns the result commit and its bundle.
async fn result_of(
    repo: &Repo,
    dir: &Path,
    snap: &perry_runner::snapshot::Snapshot,
    change: impl FnOnce(&Path),
) -> (String, Vec<u8>) {
    let exec = TempDir::new().unwrap();
    let e = exec.path();
    git(e, &["init", "-q", "-b", "x"]);
    let bundle = repo.bundle(snap, None).await.unwrap().unwrap();
    let side = TempDir::new().unwrap();
    let bundle_file = side.path().join("in.bundle");
    std::fs::write(&bundle_file, bundle).unwrap();
    git(e, &["bundle", "unbundle", bundle_file.to_str().unwrap()]);
    git(e, &["checkout", "-q", "--detach", &snap.commit]);
    change(e);
    git(e, &["add", "-Af"]);
    git(e, &["commit", "-q", "-m", "result"]);
    let commit = git(e, &["rev-parse", "HEAD"]);
    git(e, &["update-ref", "refs/heads/result", &commit]);
    let out = Command::new("git")
        .args([
            "bundle",
            "create",
            "-",
            "refs/heads/result",
            "--not",
            &snap.commit,
        ])
        .current_dir(e)
        .output()
        .unwrap();
    assert!(out.status.success());
    let _ = dir;
    (commit, out.stdout)
}

#[tokio::test]
async fn a_result_merges_into_a_changed_worktree() {
    use std::os::unix::fs::PermissionsExt;
    let dir = committed();
    let p = dir.path();
    write(p, "scripts/run.sh", "echo\n");
    let repo = Repo::open(p).await.unwrap();
    let snap = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let (commit, bundle) = result_of(&repo, p, &snap, |e| {
        write(e, "a.txt", "from the runner\n");
        write(e, "gen/out.txt", "generated\n");
        std::fs::remove_file(e.join("b.txt")).unwrap();
        std::fs::set_permissions(
            e.join("scripts/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::os::unix::fs::symlink("a.txt", e.join("link")).unwrap();
    })
    .await;
    // The agent changed another file while the command ran.
    write(p, "src/main.rs", "fn main() { println!(); }\n");
    repo.import_result(&bundle, &snap.commit, &commit)
        .await
        .unwrap();
    let report = repo
        .merge_back(&snap.commit, &commit, &no_rules(p))
        .await
        .unwrap();

    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "from the runner\n"
    );
    assert_eq!(
        std::fs::read_to_string(p.join("gen/out.txt")).unwrap(),
        "generated\n"
    );
    assert!(!p.join("b.txt").exists());
    assert_eq!(
        std::fs::read_to_string(p.join("src/main.rs")).unwrap(),
        "fn main() { println!(); }\n",
        "the local change stays"
    );
    assert_eq!(
        std::fs::metadata(p.join("scripts/run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111
    );
    assert_eq!(
        std::fs::read_link(p.join("link")).unwrap().to_str(),
        Some("a.txt")
    );
    let mut written = report.written.clone();
    written.sort();
    assert_eq!(written, ["a.txt", "gen/out.txt", "link", "scripts/run.sh"]);
    assert_eq!(report.deleted, ["b.txt"]);
    // The index and HEAD are not changed by the merge.
    assert_eq!(git(p, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
}

#[tokio::test]
async fn a_conflict_leaves_the_worktree_file_and_is_reported() {
    let dir = committed();
    let p = dir.path();
    let repo = Repo::open(p).await.unwrap();
    let snap = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let (commit, bundle) = result_of(&repo, p, &snap, |e| {
        write(e, "a.txt", "runner\n");
        write(e, "b.txt", "two\nmore\n");
    })
    .await;
    write(p, "a.txt", "local\n");
    repo.import_result(&bundle, &snap.commit, &commit)
        .await
        .unwrap();
    let report = repo
        .merge_back(&snap.commit, &commit, &no_rules(p))
        .await
        .unwrap();

    assert_eq!(std::fs::read_to_string(p.join("a.txt")).unwrap(), "local\n");
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].path, "a.txt");
    assert_eq!(report.written, ["b.txt"]);
    assert_eq!(
        std::fs::read_to_string(p.join("b.txt")).unwrap(),
        "two\nmore\n"
    );
}

#[tokio::test]
async fn a_result_never_writes_through_a_link_or_over_a_local_ignored_file() {
    let dir = committed();
    let p = dir.path();
    let repo = Repo::open(p).await.unwrap();
    let snap = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let (commit, bundle) = result_of(&repo, p, &snap, |e| {
        write(e, "linked/file.txt", "x\n");
        write(e, "debug.log", "from the runner\n");
    })
    .await;
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), p.join("linked")).unwrap();
    write(p, "debug.log", "local ignored\n");
    repo.import_result(&bundle, &snap.commit, &commit)
        .await
        .unwrap();
    let report = repo
        .merge_back(&snap.commit, &commit, &no_rules(p))
        .await
        .unwrap();

    assert!(!outside.path().join("file.txt").exists());
    assert_eq!(
        std::fs::read_to_string(p.join("debug.log")).unwrap(),
        "local ignored\n"
    );
    let paths: Vec<_> = report.conflicts.iter().map(|c| c.path.as_str()).collect();
    assert!(paths.contains(&"linked"), "{report:?}");
    assert!(paths.contains(&"debug.log"), "{report:?}");
    assert!(
        std::fs::symlink_metadata(p.join("linked"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[tokio::test]
async fn a_result_that_is_not_a_child_of_the_snapshot_is_refused() {
    let dir = committed();
    let p = dir.path();
    let repo = Repo::open(p).await.unwrap();
    let snap = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let (_, bundle) = result_of(&repo, p, &snap, |e| write(e, "x.txt", "x\n")).await;
    write(p, "a.txt", "changed\n");
    let other = repo.snapshot("s", &no_rules(p)).await.unwrap();
    let head = git(p, &["rev-parse", "HEAD"]);
    let err = repo
        .import_result(&bundle, &other.commit, &head)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not a child") || err.to_string().contains("result"),
        "{err}"
    );
    assert!(
        repo.import_result(&bundle, &snap.commit, "nope")
            .await
            .is_err()
    );
}
