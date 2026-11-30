//! Tests on temporary repositories. They use no network and no global config.

use std::path::{Path, PathBuf};

use perry_git::{BranchOutcome, Git, RestoreSource};
use tempfile::TempDir;

struct Env {
    dir: TempDir,
    git: Git,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let git = Git::new()
            .with_env("HOME", &home)
            .with_env("XDG_CONFIG_HOME", home.join("xdg"))
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_AUTHOR_NAME", "Test")
            .with_env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .with_env("GIT_COMMITTER_NAME", "Test")
            .with_env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        Self { dir, git }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Run raw git in `cwd` with the test environment.
    async fn sh(&self, cwd: &Path, args: &[&str]) -> String {
        let out = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Make a project with one commit on `main`.
    async fn project(&self) -> PathBuf {
        let p = self.path("project");
        self.git.init_project(&p, Some("main")).await.unwrap();
        std::fs::write(p.join("a.txt"), "a\n").unwrap();
        self.sh(&p, &["add", "."]).await;
        self.sh(&p, &["commit", "-q", "-m", "first"]).await;
        p
    }

    async fn commit_file(&self, cwd: &Path, name: &str) {
        std::fs::write(cwd.join(name), name).unwrap();
        self.sh(cwd, &["add", name]).await;
        self.sh(cwd, &["commit", "-q", "-m", name]).await;
    }
}

#[tokio::test]
async fn init_creates_empty_repository() {
    let env = Env::new();
    let p = env.path("nested/new");
    env.git.init_project(&p, Some("main")).await.unwrap();
    let head = env.sh(&p, &["symbolic-ref", "HEAD"]).await;
    assert_eq!(head, "refs/heads/main");
    // The first commit is empty.
    assert_eq!(env.sh(&p, &["rev-list", "--count", "HEAD"]).await, "1");
    assert_eq!(env.sh(&p, &["ls-tree", "-r", "HEAD"]).await, "");
}

#[tokio::test]
async fn init_works_without_a_git_identity() {
    let dir = tempfile::tempdir().unwrap();
    let git = Git::new()
        .with_env("HOME", dir.path())
        .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
        .with_env("GIT_CONFIG_NOSYSTEM", "1");
    let p = dir.path().join("p");
    git.init_project(&p, None).await.unwrap();
    // No identity is set, so the first commit has the Perry author.
    let out = tokio::process::Command::new("git")
        .args(["log", "--format=%an <%ae>|%cn <%ce>|%s"])
        .current_dir(&p)
        .output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "Perry <perry@localhost>|Perry <perry@localhost>|Initial commit"
    );
    git.create_worktree(&p, &dir.path().join("wt"), "HEAD")
        .await
        .unwrap();
}

#[tokio::test]
async fn init_ignores_identity_env_hooks_and_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let tpl = dir.path().join("tpl/hooks");
    std::fs::create_dir_all(&tpl).unwrap();
    for hook in ["prepare-commit-msg", "commit-msg", "pre-commit"] {
        let f = tpl.join(hook);
        std::fs::write(&f, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let git = Git::new()
        .with_env("HOME", dir.path())
        .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
        .with_env("GIT_CONFIG_NOSYSTEM", "1")
        .with_env("GIT_TEMPLATE_DIR", dir.path().join("tpl"))
        .with_env("GIT_AUTHOR_NAME", "Other")
        .with_env("GIT_AUTHOR_EMAIL", "other@example.invalid");
    let p = dir.path().join("p");
    git.init_project(&p, Some("main")).await.unwrap();
    let log = tokio::process::Command::new("git")
        .args(["log", "--format=%an|%cn|%s"])
        .current_dir(&p)
        .output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout).trim(),
        "Perry|Perry|Initial commit"
    );
}

#[tokio::test]
async fn init_adds_no_commit_to_an_existing_repository() {
    let env = Env::new();
    let p = env.project().await;
    std::fs::write(p.join("staged.txt"), "s").unwrap();
    env.sh(&p, &["add", "staged.txt"]).await;
    let before = env.sh(&p, &["rev-list", "--count", "HEAD"]).await;
    env.git.init_project(&p, Some("main")).await.unwrap();
    assert_eq!(env.sh(&p, &["rev-list", "--count", "HEAD"]).await, before);
    // An unborn repository with a staged file gets an empty commit.
    let q = env.path("unborn");
    env.sh(
        &env.path(""),
        &["init", "-q", "--initial-branch=main", "unborn"],
    )
    .await;
    std::fs::write(q.join("f.txt"), "f").unwrap();
    env.sh(&q, &["add", "f.txt"]).await;
    env.git.init_project(&q, Some("main")).await.unwrap();
    assert_eq!(env.sh(&q, &["ls-tree", "-r", "HEAD"]).await, "");
}

#[tokio::test]
async fn worktree_works_in_a_new_project() {
    let env = Env::new();
    let p = env.path("fresh");
    env.git.init_project(&p, Some("main")).await.unwrap();
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    assert_eq!(
        env.git.current_branch(&wt.path).await.unwrap().as_deref(),
        Some(wt.branch.as_str())
    );
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::Deleted);
    let wt2 = env.path("wt2");
    env.git
        .add_worktree(&p, &wt2, "perry/x", "main")
        .await
        .unwrap();
}

#[tokio::test]
async fn worktree_in_clone_of_empty_remote_reports_missing_base() {
    let env = Env::new();
    let bare = env.path("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    env.sh(&bare, &["init", "-q", "--bare", "--initial-branch=main"])
        .await;
    let p = env.path("clone");
    env.git
        .clone_project(bare.to_str().unwrap(), &p)
        .await
        .unwrap();
    let err = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap_err();
    assert!(
        matches!(err, perry_git::Error::BaseNotCommit { .. }),
        "{err}"
    );
    let err = env
        .git
        .add_worktree(&p, &env.path("wt3"), "perry/a", "main")
        .await
        .unwrap_err();
    assert!(
        matches!(err, perry_git::Error::BaseNotCommit { .. }),
        "{err}"
    );
    assert!(!env.path("wt3").exists());
}

#[tokio::test]
async fn clone_from_local_path() {
    let env = Env::new();
    let src = env.project().await;
    let dest = env.path("deep/clone");
    env.git
        .clone_project(src.to_str().unwrap(), &dest)
        .await
        .unwrap();
    assert!(dest.join("a.txt").exists());
}

#[tokio::test]
async fn clone_rejects_option_like_source() {
    let env = Env::new();
    let err = env
        .git
        .clone_project("--upload-pack=x", &env.path("c"))
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::InvalidInput(_)));
}

#[tokio::test]
async fn clone_missing_source_fails() {
    let env = Env::new();
    let err = env
        .git
        .clone_project("/does/not/exist", &env.path("c"))
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::Command { .. }));
}

#[tokio::test]
async fn create_worktree_makes_unique_branches() {
    let env = Env::new();
    let p = env.project().await;
    let dir = env.path("wt/project");
    let a = env.git.create_worktree(&p, &dir, "main").await.unwrap();
    let b = env.git.create_worktree(&p, &dir, "main").await.unwrap();
    assert_ne!(a.slug, b.slug);
    assert_eq!(a.branch, format!("perry/{}", a.slug));
    assert_eq!(a.path, dir.join(&a.slug));
    assert!(a.path.join("a.txt").exists());
    let head = env.sh(&a.path, &["symbolic-ref", "--short", "HEAD"]).await;
    assert_eq!(head, a.branch);
}

#[tokio::test]
async fn create_worktree_bad_base_fails() {
    let env = Env::new();
    let p = env.project().await;
    let dir = env.path("wt");
    let err = env
        .git
        .create_worktree(&p, &dir, "no-such-branch")
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::BaseNotCommit { .. }));
    let err = env.git.create_worktree(&p, &dir, "--x").await.unwrap_err();
    assert!(matches!(err, perry_git::Error::InvalidInput(_)));
}

#[tokio::test]
async fn create_worktree_in_repository_without_commits_fails() {
    let env = Env::new();
    let p = env.path("empty");
    env.sh(
        &env.path(""),
        &["init", "-q", "--initial-branch=main", "empty"],
    )
    .await;
    let err = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::BaseNotCommit { .. }));
}

#[tokio::test]
async fn status_clean_ahead_behind_and_dirty() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();

    let s = env.git.worktree_status(&wt.path, "main").await.unwrap();
    assert_eq!(s.branch.as_deref(), Some(wt.branch.as_str()));
    assert_eq!(
        (s.ahead, s.behind, s.changed_files, s.dirty),
        (0, 0, 0, false)
    );

    env.commit_file(&wt.path, "w1.txt").await;
    env.commit_file(&wt.path, "w2.txt").await;
    env.commit_file(&p, "m1.txt").await;
    let s = env.git.worktree_status(&wt.path, "main").await.unwrap();
    assert_eq!((s.ahead, s.behind), (2, 1));
    assert!(!s.dirty);

    // Unstaged, staged, untracked and renamed paths each count once.
    std::fs::write(wt.path.join("a.txt"), "changed\n").unwrap();
    std::fs::write(wt.path.join("new dir file.txt"), "x").unwrap();
    env.sh(&wt.path, &["mv", "w1.txt", "w1-renamed.txt"]).await;
    std::fs::write(wt.path.join("staged.txt"), "s").unwrap();
    env.sh(&wt.path, &["add", "staged.txt"]).await;
    let s = env.git.worktree_status(&wt.path, "main").await.unwrap();
    assert_eq!(s.changed_files, 4);
    assert!(s.dirty);
}

#[tokio::test]
async fn status_reports_detached_head() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    env.sh(&wt.path, &["checkout", "-q", "--detach"]).await;
    let s = env.git.worktree_status(&wt.path, "main").await.unwrap();
    assert_eq!(s.branch, None);
}

#[tokio::test]
async fn status_bad_base_fails() {
    let env = Env::new();
    let p = env.project().await;
    assert!(env.git.worktree_status(&p, "nope").await.is_err());
    assert!(env.git.worktree_status(&p, "-x").await.is_err());
}

#[tokio::test]
async fn remove_deletes_branch_without_new_commits() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert!(out.worktree_removed);
    assert_eq!(out.branch, BranchOutcome::Deleted);
    assert!(!wt.path.exists());
    let branches = env.sh(&p, &["branch", "--list", &wt.branch]).await;
    assert!(branches.is_empty());
}

#[tokio::test]
async fn remove_deletes_merged_branch() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    env.commit_file(&wt.path, "w.txt").await;
    env.sh(&p, &["merge", "-q", "--no-ff", "-m", "merge", &wt.branch])
        .await;
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::Deleted);
    assert!(
        env.sh(&p, &["branch", "--list", &wt.branch])
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn remove_deletes_merged_branch_when_main_checkout_is_elsewhere() {
    // The main checkout has another branch checked out. The check must use
    // the base, not HEAD.
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    env.commit_file(&wt.path, "w.txt").await;
    env.sh(&p, &["merge", "-q", "--no-ff", "-m", "merge", &wt.branch])
        .await;
    env.sh(&p, &["checkout", "-q", "-b", "other", "HEAD~1"])
        .await;
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::Deleted);
}

#[tokio::test]
async fn remove_keeps_unmerged_branch() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    env.commit_file(&wt.path, "w.txt").await;
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert!(out.worktree_removed);
    assert_eq!(out.branch, BranchOutcome::KeptUnmerged);
    assert!(!wt.path.exists());
    assert!(
        !env.sh(&p, &["branch", "--list", &wt.branch])
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn remove_dirty_needs_force() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    std::fs::write(wt.path.join("dirty.txt"), "x").unwrap();
    env.sh(&wt.path, &["add", "dirty.txt"]).await;
    let err = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await;
    assert!(err.is_err());
    assert!(wt.path.exists());
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", true)
        .await
        .unwrap();
    assert!(out.worktree_removed);
    assert_eq!(out.branch, BranchOutcome::Deleted);
}

#[tokio::test]
async fn remove_handles_missing_directory_and_branch() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    std::fs::remove_dir_all(&wt.path).unwrap();
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert!(!out.worktree_removed);
    assert_eq!(out.branch, BranchOutcome::Deleted);
    // A second call finds no branch.
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::Missing);
}

#[tokio::test]
async fn list_and_prune() {
    let env = Env::new();
    let p = env.project().await;
    let dir = env.path("wt dir");
    let a = env.git.create_worktree(&p, &dir, "main").await.unwrap();
    let b = env.git.create_worktree(&p, &dir, "main").await.unwrap();

    let list = env.git.list_worktrees(&p).await.unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].branch.as_deref(), Some("main"));
    let found = list.iter().find(|w| w.branch.as_deref() == Some(&a.branch));
    let found = found.expect("worktree a is listed");
    assert!(found.path.ends_with(&a.slug));
    assert!(!found.prunable);
    assert!(found.head.is_some());

    std::fs::remove_dir_all(&b.path).unwrap();
    let list = env.git.list_worktrees(&p).await.unwrap();
    assert!(list.iter().any(|w| w.prunable));
    env.git.prune_worktrees(&p).await.unwrap();
    let list = env.git.list_worktrees(&p).await.unwrap();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|w| !w.prunable));
}

#[tokio::test]
async fn list_missing_repository_fails() {
    let env = Env::new();
    let err = env.git.list_worktrees(&env.path("none")).await;
    assert!(err.is_err());
}

#[tokio::test]
async fn remove_with_bad_base_changes_nothing() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env
        .git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
    let res = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "no-such-base", false)
        .await;
    assert!(res.is_err());
    assert!(wt.path.exists());
    assert!(
        !env.sh(&p, &["branch", "--list", &wt.branch])
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn create_worktree_with_relative_dir_uses_caller_path() {
    // A relative path must mean the same for this crate and for git.
    let env = Env::new();
    let p = env.project().await;
    let rel = Path::new("target/perry-git-rel-test");
    let wt = env.git.create_worktree(&p, rel, "main").await.unwrap();
    assert!(wt.path.is_absolute());
    assert!(wt.path.join("a.txt").exists());
    let out = env
        .git
        .remove_worktree(&p, &wt.path, &wt.branch, "main", false)
        .await
        .unwrap();
    assert!(out.worktree_removed);
    std::fs::remove_dir_all(rel).ok();
}

#[tokio::test]
async fn clone_branch_and_current_branch() {
    let env = Env::new();
    let src = env.project().await;
    env.sh(&src, &["branch", "dev"]).await;
    let dest = env.path("clone-dev");
    env.git
        .clone_branch(src.to_str().unwrap(), &dest, Some("dev"))
        .await
        .unwrap();
    assert_eq!(
        env.git.current_branch(&dest).await.unwrap().as_deref(),
        Some("dev")
    );
    let default = env.path("clone-default");
    env.git
        .clone_branch(src.to_str().unwrap(), &default, None)
        .await
        .unwrap();
    assert_eq!(
        env.git.current_branch(&default).await.unwrap().as_deref(),
        Some("main")
    );
}

#[tokio::test]
async fn current_branch_of_empty_repository_is_the_unborn_branch() {
    let env = Env::new();
    let p = env.path("empty");
    env.sh(
        &env.path(""),
        &["init", "-q", "--initial-branch=trunk", "empty"],
    )
    .await;
    assert_eq!(
        env.git.current_branch(&p).await.unwrap().as_deref(),
        Some("trunk")
    );
}

#[tokio::test]
async fn add_worktree_uses_the_given_path_and_branch() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env.path("wts/app/fix");
    env.git
        .add_worktree(&p, &wt, "perry/fix", "main")
        .await
        .unwrap();
    assert!(wt.join("a.txt").exists());
    assert_eq!(
        env.git.current_branch(&wt).await.unwrap().as_deref(),
        Some("perry/fix")
    );
    // A second call with the same path fails and changes nothing.
    assert!(
        env.git
            .add_worktree(&p, &wt, "perry/other", "main")
            .await
            .is_err()
    );
    assert!(
        env.git
            .add_worktree(&p, &env.path("x"), "-bad", "main")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn make_initial_commit_repairs_an_unborn_repository() {
    let env = Env::new();
    let p = env.path("old");
    env.sh(
        &env.path(""),
        &["init", "-q", "--initial-branch=main", "old"],
    )
    .await;
    std::fs::write(p.join("f.txt"), "f").unwrap();
    env.sh(&p, &["add", "f.txt"]).await;
    assert!(env.git.make_initial_commit(&p).await.unwrap());
    assert_eq!(env.sh(&p, &["rev-list", "--count", "HEAD"]).await, "1");
    assert_eq!(env.sh(&p, &["ls-tree", "-r", "HEAD"]).await, "");
    assert_eq!(
        env.sh(&p, &["log", "-1", "--format=%an <%ae>"]).await,
        "Perry <perry@localhost>"
    );
    // The repair is idempotent.
    let head = env.sh(&p, &["rev-parse", "HEAD"]).await;
    assert!(!env.git.make_initial_commit(&p).await.unwrap());
    assert_eq!(env.sh(&p, &["rev-parse", "HEAD"]).await, head);
    // A worktree works after the repair.
    env.git
        .create_worktree(&p, &env.path("wt"), "main")
        .await
        .unwrap();
}

#[tokio::test]
async fn make_initial_commit_keeps_an_existing_commit() {
    let env = Env::new();
    let p = env.project().await;
    let head = env.sh(&p, &["rev-parse", "HEAD"]).await;
    assert!(!env.git.make_initial_commit(&p).await.unwrap());
    assert_eq!(env.sh(&p, &["rev-parse", "HEAD"]).await, head);
}

#[tokio::test]
async fn add_worktree_returns_the_commit_that_the_branch_starts_at() {
    let env = Env::new();
    let p = env.project().await;
    let tip = env.sh(&p, &["rev-parse", "main"]).await;
    let commit = env
        .git
        .add_worktree(&p, &env.path("wts/a"), "perry/a", "main")
        .await
        .unwrap();
    assert_eq!(commit, tip);
    // The base moves on. The stored commit still names the start of the first branch.
    env.commit_file(&p, "later.txt").await;
    assert_ne!(env.sh(&p, &["rev-parse", "main"]).await, commit);
}

#[tokio::test]
async fn restore_uses_the_kept_branch() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env.path("wts/app/fix");
    env.git
        .add_worktree(&p, &wt, "perry/fix", "main")
        .await
        .unwrap();
    env.commit_file(&wt, "work.txt").await;
    let out = env
        .git
        .remove_worktree(&p, &wt, "perry/fix", "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::KeptUnmerged);
    assert!(!wt.exists());

    let source = env
        .git
        .restore_worktree(
            &p,
            &wt,
            "perry/fix",
            "main",
            Some("0000000000000000000000000000000000000000"),
        )
        .await
        .unwrap();
    assert_eq!(source, RestoreSource::Branch);
    assert!(wt.join("work.txt").exists());
    assert_eq!(
        env.git.current_branch(&wt).await.unwrap().as_deref(),
        Some("perry/fix")
    );
    // A repeated call finds the worktree and changes nothing.
    let source = env
        .git
        .restore_worktree(&p, &wt, "perry/fix", "main", None)
        .await
        .unwrap();
    assert_eq!(source, RestoreSource::AlreadyPresent);
}

#[tokio::test]
async fn restore_makes_a_deleted_branch_again_at_the_base_commit() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env.path("wts/app/fix");
    let start = env
        .git
        .add_worktree(&p, &wt, "perry/fix", "main")
        .await
        .unwrap();
    // The archive deletes the branch (no commits outside the base).
    let out = env
        .git
        .remove_worktree(&p, &wt, "perry/fix", "main", false)
        .await
        .unwrap();
    assert_eq!(out.branch, BranchOutcome::Deleted);
    // The base branch moves on. The restored branch must start at the old commit.
    env.commit_file(&p, "later.txt").await;
    let source = env
        .git
        .restore_worktree(&p, &wt, "perry/fix", "main", Some(&start))
        .await
        .unwrap();
    assert_eq!(source, RestoreSource::BaseCommit);
    assert!(!wt.join("later.txt").exists());
    assert_eq!(env.sh(&wt, &["rev-parse", "HEAD"]).await, start);
}

#[tokio::test]
async fn restore_without_a_base_commit_uses_the_base_tip() {
    let env = Env::new();
    let p = env.project().await;
    let wt = env.path("wts/app/fix");
    env.git
        .add_worktree(&p, &wt, "perry/fix", "main")
        .await
        .unwrap();
    env.git
        .remove_worktree(&p, &wt, "perry/fix", "main", false)
        .await
        .unwrap();
    env.commit_file(&p, "later.txt").await;
    let tip = env.sh(&p, &["rev-parse", "main"]).await;
    // A row from before the base commit was stored, and a commit that is gone: both use the tip.
    for (n, commit) in [
        (0, None),
        (1, Some("1111111111111111111111111111111111111111")),
    ] {
        let wt = env.path(&format!("wts/app/again{n}"));
        let source = env
            .git
            .restore_worktree(&p, &wt, &format!("perry/again{n}"), "main", commit)
            .await
            .unwrap();
        assert_eq!(source, RestoreSource::BaseTip);
        assert_eq!(env.sh(&wt, &["rev-parse", "HEAD"]).await, tip);
    }
}

#[tokio::test]
async fn restore_fails_for_a_used_path_and_a_missing_base() {
    let env = Env::new();
    let p = env.project().await;
    // The path exists and is not a worktree of the branch.
    let busy = env.path("wts/busy");
    std::fs::create_dir_all(&busy).unwrap();
    let err = env
        .git
        .restore_worktree(&p, &busy, "perry/x", "main", None)
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::PathExists { .. }), "{err}");
    assert!(busy.exists());
    // The base branch is gone and the branch is gone.
    let err = env
        .git
        .restore_worktree(&p, &env.path("wts/y"), "perry/y", "gone", None)
        .await
        .unwrap_err();
    assert!(matches!(err, perry_git::Error::BaseMissing { .. }), "{err}");
    assert!(!env.path("wts/y").exists());
}

#[tokio::test]
async fn checkout_uses_a_local_branch_and_is_repeatable() {
    let env = Env::new();
    let p = env.project().await;
    env.sh(&p, &["branch", "release"]).await;
    let release = env.sh(&p, &["rev-parse", "release"]).await;
    let commit = env.git.checkout_branch(&p, "release").await.unwrap();
    assert_eq!(commit, release);
    assert_eq!(
        env.sh(&p, &["symbolic-ref", "--short", "HEAD"]).await,
        "release"
    );
    // A second call changes nothing.
    assert_eq!(
        env.git.checkout_branch(&p, "release").await.unwrap(),
        release
    );
    // Back to main.
    env.git.checkout_branch(&p, "main").await.unwrap();
    assert_eq!(
        env.sh(&p, &["symbolic-ref", "--short", "HEAD"]).await,
        "main"
    );
}

#[tokio::test]
async fn checkout_fetches_a_branch_that_only_origin_has() {
    let env = Env::new();
    let origin = env.project().await;
    env.sh(&origin, &["branch", "feature"]).await;
    env.sh(&origin, &["checkout", "-q", "feature"]).await;
    env.commit_file(&origin, "f.txt").await;
    env.sh(&origin, &["checkout", "-q", "main"]).await;
    let feature = env.sh(&origin, &["rev-parse", "feature"]).await;
    let clone = env.path("clone");
    env.git
        .clone_project(origin.to_str().unwrap(), &clone)
        .await
        .unwrap();
    // A branch made on origin after the clone is fetched on demand.
    env.sh(&origin, &["branch", "later", "feature"]).await;
    let commit = env.git.checkout_branch(&clone, "later").await.unwrap();
    assert_eq!(commit, feature);
    assert_eq!(
        env.sh(&clone, &["rev-parse", "--abbrev-ref", "later@{upstream}"])
            .await,
        "origin/later"
    );
}

#[tokio::test]
async fn checkout_errors() {
    use perry_git::Error;
    let env = Env::new();
    let p = env.project().await;
    // No origin and no local branch.
    assert!(matches!(
        env.git.checkout_branch(&p, "nope").await,
        Err(Error::BranchMissing { .. })
    ));
    // Bad names.
    assert!(matches!(
        env.git.checkout_branch(&p, "-x").await,
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        env.git.checkout_branch(&p, "a..b").await,
        Err(Error::InvalidInput(_))
    ));
    // The origin has no such branch.
    let clone = env.path("clone");
    env.git
        .clone_project(p.to_str().unwrap(), &clone)
        .await
        .unwrap();
    assert!(matches!(
        env.git.checkout_branch(&clone, "nope").await,
        Err(Error::BranchMissing { .. })
    ));
    // A dirty tracked file blocks a change. An untracked file does not.
    env.sh(&p, &["branch", "other"]).await;
    std::fs::write(p.join("a.txt"), "changed\n").unwrap();
    assert!(matches!(
        env.git.checkout_branch(&p, "other").await,
        Err(Error::DirtyTree)
    ));
    env.sh(&p, &["checkout", "--", "a.txt"]).await;
    std::fs::write(p.join("untracked.txt"), "u").unwrap();
    env.git.checkout_branch(&p, "other").await.unwrap();
    // A branch of another worktree is refused.
    let wt = env.path("wt");
    env.sh(
        &p,
        &["worktree", "add", "-q", "-b", "busy", wt.to_str().unwrap()],
    )
    .await;
    assert!(matches!(
        env.git.checkout_branch(&p, "busy").await,
        Err(Error::BranchInUse { .. })
    ));
}

#[tokio::test]
async fn fork_worktree_starts_at_head_of_the_source_without_uncommitted_changes() {
    let env = Env::new();
    let p = env.project().await;
    let src = env.path("wts/app/src");
    env.git
        .add_worktree(&p, &src, "perry/src", "main")
        .await
        .unwrap();
    std::fs::write(src.join("committed.txt"), "c").unwrap();
    env.sh(&src, &["add", "committed.txt"]).await;
    env.sh(&src, &["commit", "-q", "-m", "work"]).await;
    std::fs::write(src.join("dirty.txt"), "d").unwrap();
    std::fs::write(src.join("a.txt"), "changed\n").unwrap();
    let head = env.sh(&src, &["rev-parse", "HEAD"]).await;

    let dst = env.path("wts/app/dst");
    let commit = env
        .git
        .fork_worktree(&p, &dst, "perry/dst", &src)
        .await
        .unwrap();
    assert_eq!(commit, head);
    assert_eq!(env.sh(&dst, &["rev-parse", "HEAD"]).await, head);
    assert!(dst.join("committed.txt").exists());
    assert!(!dst.join("dirty.txt").exists());
    assert_eq!(std::fs::read_to_string(dst.join("a.txt")).unwrap(), "a\n");
    assert_eq!(
        env.git.current_branch(&dst).await.unwrap().as_deref(),
        Some("perry/dst")
    );
    // A source that is not a repository, or a path that exists, fails.
    assert!(
        env.git
            .fork_worktree(&p, &env.path("wts/app/x"), "perry/x", &env.path("nowhere"))
            .await
            .is_err()
    );
    assert!(
        env.git
            .fork_worktree(&p, &dst, "perry/y", &src)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn list_branches_has_local_and_remote_branches_with_a_filter_and_a_limit() {
    let env = Env::new();
    let p = env.project().await;
    env.sh(&p, &["branch", "feature/login"]).await;
    env.sh(&p, &["branch", "bugfix/Logout"]).await;
    // A remote-tracking branch, one with a local twin and `origin/HEAD`.
    let head = env.sh(&p, &["rev-parse", "HEAD"]).await;
    for r in [
        "refs/remotes/origin/main",
        "refs/remotes/origin/release",
        "refs/remotes/origin/feature/login",
    ] {
        env.sh(&p, &["update-ref", r, &head]).await;
    }
    env.sh(
        &p,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )
    .await;

    let all = env.git.list_branches(&p, None, 50).await.unwrap();
    let names: Vec<(&str, bool)> = all.iter().map(|b| (b.name.as_str(), b.remote)).collect();
    assert_eq!(
        names,
        [
            ("bugfix/Logout", false),
            ("feature/login", false),
            ("main", false),
            ("origin/release", true),
        ]
    );
    let found = env.git.list_branches(&p, Some("LOG"), 50).await.unwrap();
    assert_eq!(found.len(), 2);
    let none = env.git.list_branches(&p, Some("zzz"), 50).await.unwrap();
    assert!(none.is_empty());
    let one = env.git.list_branches(&p, None, 1).await.unwrap();
    assert_eq!(one.len(), 1);
}
