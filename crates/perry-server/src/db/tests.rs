//! Tests on in-memory and temp-file SQLite databases.

use super::*;

pub(super) fn key() -> SecretsKey {
    SecretsKey::from_slice(&[7u8; 32]).unwrap()
}

pub(super) async fn db() -> Db {
    let db = Db::open_memory(key()).await.unwrap();
    db.migrate().await.unwrap();
    db
}

pub(super) async fn user(db: &Db, sub: &str, is_admin: bool) -> User {
    db.upsert_user_from_oidc(OidcLogin {
        issuer: "https://auth.example".into(),
        sub: sub.into(),
        email: Some(format!("{sub}@example.com")),
        display_name: Some(sub.into()),
        is_admin,
    })
    .await
    .unwrap()
}

pub(super) async fn workspace(db: &Db, slug: &str, owner: &User) -> Workspace {
    db.create_workspace(NewWorkspace {
        slug: slug.into(),
        name: slug.to_uppercase(),
        owner_id: owner.id.clone(),
        runner_image: None,
    })
    .await
    .unwrap()
}

async fn project(db: &Db, ws: &Workspace, slug: &str) -> Project {
    db.create_project(NewProject {
        workspace_id: ws.id.clone(),
        slug: slug.into(),
        name: slug.into(),
        git_url: Some("https://git.example/x.git".into()),
        default_branch: Some("main".into()),
        path: format!("/ws/projects/{slug}"),
    })
    .await
    .unwrap()
}

fn new_session(project: &Project, user: &User) -> NewSession {
    NewSession {
        workspace_id: project.workspace_id.clone(),
        project_id: Some(project.id.clone()),
        title: Some("t".into()),
        cwd: project.path.clone(),
        worktree_id: None,
        model: None,
        trigger: SessionTrigger::Manual,
        schedule_run_id: None,
        created_by: user.id.clone(),
        client_request_id: None,
        private: false,
    }
}

fn new_schedule(ws: &Workspace, project: Option<&Project>, user: &User) -> NewSchedule {
    NewSchedule {
        workspace_id: ws.id.clone(),
        project_id: project.map(|p| p.id.clone()),
        name: "nightly".into(),
        cron: "0 3 * * *".into(),
        timezone: "UTC".into(),
        prompt: "run tests".into(),
        model: None,
        worktree_mode: WorktreeMode::FreshWorktree,
        branch: None,
        overlap: Overlap::Skip,
        catch_up: CatchUp::Skip,
        enabled: true,
        next_run_at: Some("2026-11-29T03:00:00.000Z".into()),
        created_by: user.id.clone(),
        private: false,
    }
}

/// Close the pool and open the file again, as the server does at a start. A pooled
/// connection that ran a query before a migration can keep the old table layout, and sqlx
/// then reads a wrong column count ("index out of bounds").
async fn reopen(db: Db, path: &std::path::Path) -> Db {
    db.close().await;
    Db::open(path, key()).await.unwrap()
}

#[tokio::test]
async fn migrations_run_twice() {
    let db = db().await;
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();
}

/// A database with data at migration 0002 gets 0003 (session marks) and 0004 (delegates) in
/// order. The rows, the prompts and the foreign keys stay. Both new column sets work.
#[tokio::test]
async fn migrations_0003_and_0004_keep_existing_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("perry.db");
    let db = Db::open(&path, key()).await.unwrap();
    // Apply only the migrations up to 0002.
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    assert!(all.iter().any(|m| m.version == 3) && all.iter().any(|m| m.version == 4));
    old.migrations = std::borrow::Cow::Owned(all.into_iter().filter(|m| m.version <= 2).collect());
    old.run(db.pool()).await.unwrap();
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('s1', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at) VALUES ('sp', 's1', 'u', 'prompt', 'hi', 't')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    // Apply all migrations: 0003 to 0009 run, in order (0008 too).
    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();
    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(
        versions,
        vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 111, 112, 114, 129, 143, 149,
            155, 156, 158, 164, 166
        ]
    );
    let prompts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_prompts")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(prompts, 1);
    let rev: i64 = sqlx::query_scalar("SELECT activity_rev FROM sessions WHERE id = 's1'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(rev, 0);
    // The row from before 0006 has `rev` 0.
    let row_rev: i64 = sqlx::query_scalar("SELECT rev FROM sessions WHERE id = 's1'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(row_rev, 0);
    // The delegate trigger and the marks table work on the migrated data.
    let (child, created) = db
        .create_delegate_session(NewDelegateSession {
            parent_session_id: "s1".into(),
            delegate_key: "s1/call-1".into(),
            title: None,
            model: None,
        })
        .await
        .unwrap();
    assert!(created);
    assert_eq!(child.parent_session_id.as_deref(), Some("s1"));
    sqlx::query("INSERT INTO session_marks (user_id, session_id, seen_rev) VALUES ('u', 's1', 0)")
        .execute(db.pool())
        .await
        .unwrap();
    let fk: Vec<(String,)> = sqlx::query_as("SELECT 'x' FROM pragma_foreign_key_check")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(fk.is_empty());
}

#[tokio::test]
async fn file_database_uses_wal_and_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("perry.db");
    let db = Db::open(&path, key()).await.unwrap();
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(fk, 1);
    db.close().await;
    // Open again: data and migrations persist.
    let db = Db::open(&path, key()).await.unwrap();
    db.migrate().await.unwrap();
}

#[tokio::test]
async fn users_and_tokens() {
    let db = db().await;
    let a = user(&db, "alice", false).await;
    // Second login updates the same row.
    let again = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "https://auth.example".into(),
            sub: "alice".into(),
            email: Some("new@example.com".into()),
            display_name: None,
            is_admin: true,
        })
        .await
        .unwrap();
    assert_eq!(again.id, a.id);
    assert_eq!(again.email.as_deref(), Some("new@example.com"));
    assert!(again.is_admin);
    assert_eq!(db.list_users().await.unwrap().len(), 1);
    assert_eq!(
        db.get_user_by_oidc("https://auth.example", "alice")
            .await
            .unwrap()
            .unwrap()
            .id,
        a.id
    );
    assert!(db.get_user("nope").await.unwrap().is_none());
    // The same sub from another issuer is another user.
    let other = db
        .upsert_user_from_oidc(OidcLogin {
            issuer: "https://other.example".into(),
            sub: "alice".into(),
            email: None,
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap();
    assert_ne!(other.id, a.id);
    assert!(!db.set_user_admin(&a.id, false).await.unwrap().is_admin);
    db.touch_user(&a.id).await.unwrap();
    assert!(matches!(
        db.touch_user("nope").await,
        Err(DbError::NotFound)
    ));

    let token = db
        .create_api_token(NewApiToken {
            user_id: a.id.clone(),
            kind: TokenKind::Desktop,
            token_hash: vec![1, 2, 3],
            name: Some("laptop".into()),
            expires_at: Some("2026-01-01T00:00:00.000Z".into()),
        })
        .await
        .unwrap();
    let found = db.get_api_token_by_hash(&[1, 2, 3]).await.unwrap().unwrap();
    assert_eq!(found, token);
    assert!(db.get_api_token_by_hash(&[9]).await.unwrap().is_none());
    // A duplicate hash is a conflict.
    let dup = db
        .create_api_token(NewApiToken {
            user_id: a.id.clone(),
            kind: TokenKind::Cli,
            token_hash: vec![1, 2, 3],
            name: None,
            expires_at: None,
        })
        .await;
    assert!(matches!(dup, Err(DbError::Conflict(_))));
    db.touch_api_token(&token.id).await.unwrap();
    assert!(
        db.get_api_token_by_hash(&[1, 2, 3])
            .await
            .unwrap()
            .unwrap()
            .last_used_at
            .is_some()
    );
    assert_eq!(db.list_api_tokens(&a.id, None).await.unwrap().len(), 1);
    assert_eq!(
        db.list_api_tokens(&a.id, Some(TokenKind::Cli))
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        db.delete_expired_api_tokens("2026-06-01T00:00:00.000Z")
            .await
            .unwrap(),
        1
    );
    assert!(matches!(
        db.delete_api_token(&token.id).await,
        Err(DbError::NotFound)
    ));
}

#[tokio::test]
async fn token_cascades_with_user() {
    let db = db().await;
    let a = user(&db, "alice", false).await;
    db.create_api_token(NewApiToken {
        user_id: a.id.clone(),
        kind: TokenKind::Cli,
        token_hash: vec![5],
        name: None,
        expires_at: None,
    })
    .await
    .unwrap();
    db.delete_user(&a.id).await.unwrap();
    assert!(db.get_api_token_by_hash(&[5]).await.unwrap().is_none());
}

#[tokio::test]
async fn workspaces_and_members() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let bob = user(&db, "bob", false).await;
    let ws = workspace(&db, "home", &alice).await;
    assert_eq!(ws.runner_state, "none");
    // The owner is a member.
    assert_eq!(
        db.member_role(&alice.id, &ws.id).await.unwrap(),
        Some(Role::Owner)
    );
    assert_eq!(db.member_role(&bob.id, &ws.id).await.unwrap(), None);
    // Slug is unique.
    let dup = db
        .create_workspace(NewWorkspace {
            slug: "home".into(),
            name: "x".into(),
            owner_id: bob.id.clone(),
            runner_image: None,
        })
        .await;
    assert!(matches!(dup, Err(DbError::Conflict(_))));
    // No half-made workspace after a failed create.
    assert_eq!(
        db.list_workspaces(WorkspaceFilter {
            include_archived: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .len(),
        1
    );
    // Unknown owner fails and leaves nothing behind.
    let bad = db
        .create_workspace(NewWorkspace {
            slug: "ghost".into(),
            name: "g".into(),
            owner_id: "no-user".into(),
            runner_image: None,
        })
        .await;
    assert!(matches!(bad, Err(DbError::Conflict(_))));
    assert!(db.get_workspace_by_slug("ghost").await.unwrap().is_none());

    assert_eq!(db.get_workspace(&ws.id).await.unwrap().unwrap(), ws);
    assert_eq!(
        db.get_workspace_by_slug("home").await.unwrap().unwrap().id,
        ws.id
    );

    // Update with three-state fields.
    let updated = db
        .update_workspace(
            &ws.id,
            UpdateWorkspace {
                name: Some("Home".into()),
                runner_state: Some("running".into()),
                runner_container_id: Some(Some("c1".into())),
                runner_image: Some(Some("img:1".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.name, "Home");
    assert_eq!(updated.runner_container_id.as_deref(), Some("c1"));
    let cleared = db
        .update_workspace(
            &ws.id,
            UpdateWorkspace {
                runner_container_id: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cleared.runner_container_id, None);
    assert_eq!(cleared.runner_image.as_deref(), Some("img:1"));
    assert_eq!(cleared.name, "Home");
    assert!(matches!(
        db.update_workspace("nope", UpdateWorkspace::default())
            .await,
        Err(DbError::NotFound)
    ));

    // Members.
    db.add_member(&ws.id, &bob.id, Role::Viewer, &alice.id)
        .await
        .unwrap();
    assert!(matches!(
        db.add_member(&ws.id, &bob.id, Role::Editor, &alice.id)
            .await,
        Err(DbError::Conflict(_))
    ));
    assert_eq!(db.list_members(&ws.id).await.unwrap().len(), 2);
    assert_eq!(db.list_memberships(&bob.id).await.unwrap().len(), 1);
    let m = db
        .update_member_role(&ws.id, &bob.id, Role::Editor)
        .await
        .unwrap();
    assert_eq!(m.role, Role::Editor);
    assert_eq!(db.get_member(&ws.id, &bob.id).await.unwrap().unwrap(), m);

    // Filter by member.
    let other = workspace(&db, "other", &alice).await;
    let bobs = db
        .list_workspaces(WorkspaceFilter {
            member_user_id: Some(bob.id.clone()),
            include_archived: false,
        })
        .await
        .unwrap();
    assert_eq!(bobs.len(), 1);
    assert_eq!(bobs[0].id, ws.id);

    // The last owner stays.
    assert!(matches!(
        db.update_member_role(&ws.id, &alice.id, Role::Viewer).await,
        Err(DbError::Conflict(_))
    ));
    assert!(matches!(
        db.remove_member(&ws.id, &alice.id).await,
        Err(DbError::Conflict(_))
    ));
    // With a second owner, the first can leave.
    db.update_member_role(&ws.id, &bob.id, Role::Owner)
        .await
        .unwrap();
    db.remove_member(&ws.id, &alice.id).await.unwrap();
    assert!(matches!(
        db.remove_member(&ws.id, &alice.id).await,
        Err(DbError::NotFound)
    ));

    // Archive.
    let archived = db.archive_workspace(&other.id).await.unwrap();
    assert!(archived.archived_at.is_some());
    let again = db.archive_workspace(&other.id).await.unwrap();
    assert_eq!(again.archived_at, archived.archived_at);
    let active = db
        .list_workspaces(WorkspaceFilter::default())
        .await
        .unwrap();
    assert_eq!(active.len(), 1);

    // An owner of a workspace cannot be deleted.
    assert!(matches!(
        db.delete_user(&alice.id).await,
        Err(DbError::Conflict(_))
    ));
    db.delete_workspace(&other.id).await.unwrap();
    assert!(db.get_workspace(&other.id).await.unwrap().is_none());
}

#[tokio::test]
async fn projects_and_worktrees() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let ws2 = workspace(&db, "work", &alice).await;
    let p = project(&db, &ws, "app").await;
    // Same slug in another workspace is allowed. In the same workspace it is not.
    project(&db, &ws2, "app").await;
    assert!(matches!(
        db.create_project(NewProject {
            workspace_id: ws.id.clone(),
            slug: "app".into(),
            name: "x".into(),
            git_url: None,
            default_branch: None,
            path: "/x".into(),
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    assert_eq!(db.get_project(&p.id).await.unwrap().unwrap(), p);
    assert_eq!(
        db.get_project_by_slug(&ws.id, "app")
            .await
            .unwrap()
            .unwrap()
            .id,
        p.id
    );
    let u = db
        .update_project(
            &p.id,
            UpdateProject {
                name: Some("App".into()),
                git_url: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(u.name, "App");
    assert_eq!(u.git_url, None);
    assert_eq!(u.default_branch.as_deref(), Some("main"));
    db.archive_project(&p.id).await.unwrap();
    assert_eq!(db.list_projects(&ws.id, false).await.unwrap().len(), 0);
    assert_eq!(db.list_projects(&ws.id, true).await.unwrap().len(), 1);

    let wt = db
        .create_worktree(NewWorktree {
            project_id: p.id.clone(),
            path: "/ws/worktrees/app/x".into(),
            branch: "perry/x".into(),
            base_branch: "main".into(),
            base_commit: None,
        })
        .await
        .unwrap();
    assert_eq!(db.get_worktree(&wt.id).await.unwrap().unwrap(), wt);
    assert_eq!(db.list_worktrees(&p.id, false).await.unwrap().len(), 1);
    let removed = db.mark_worktree_removed(&wt.id).await.unwrap();
    assert!(removed.removed_at.is_some());
    assert_eq!(db.list_worktrees(&p.id, false).await.unwrap().len(), 0);
    assert_eq!(db.list_worktrees(&p.id, true).await.unwrap().len(), 1);

    // Delete cascades to worktrees.
    db.delete_project(&p.id).await.unwrap();
    assert!(db.get_worktree(&wt.id).await.unwrap().is_none());
    assert!(matches!(
        db.delete_project(&p.id).await,
        Err(DbError::NotFound)
    ));
}

#[tokio::test]
async fn sessions_and_prompts() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let bob = user(&db, "bob", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let p1 = project(&db, &ws, "one").await;
    let p2 = project(&db, &ws, "two").await;

    let s1 = db.create_session(new_session(&p1, &alice)).await.unwrap();
    assert_eq!(s1.workspace_id, ws.id);
    assert_eq!(s1.status, SessionStatus::Idle);
    assert_eq!(s1.trigger, SessionTrigger::Manual);
    assert_eq!(s1.tokens_in, 0);
    let s2 = db.create_session(new_session(&p2, &alice)).await.unwrap();
    assert!(matches!(
        db.create_session(NewSession {
            project_id: Some("nope".into()),
            ..new_session(&p1, &alice)
        })
        .await,
        Err(DbError::NotFound)
    ));

    // A worktree of another project is refused.
    let wt = db
        .create_worktree(NewWorktree {
            project_id: p2.id.clone(),
            path: "/w".into(),
            branch: "b".into(),
            base_branch: "main".into(),
            base_commit: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        db.create_session(NewSession {
            worktree_id: Some(wt.id.clone()),
            ..new_session(&p1, &alice)
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    let s3 = db
        .create_session(NewSession {
            worktree_id: Some(wt.id.clone()),
            ..new_session(&p2, &bob)
        })
        .await
        .unwrap();

    // Update.
    let up = db
        .update_session(
            &s1.id,
            UpdateSession {
                pi_session_id: Some(Some("pi-1".into())),
                title: Some(None),
                status: Some(SessionStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(up.pi_session_id.as_deref(), Some("pi-1"));
    assert_eq!(up.title, None);
    assert_eq!(up.status, SessionStatus::Running);
    assert_eq!(
        db.get_session_by_pi_id(&ws.id, "pi-1")
            .await
            .unwrap()
            .unwrap()
            .id,
        s1.id
    );

    // Filters.
    let all = |f: SessionFilter| {
        let db = db.clone();
        async move { db.list_sessions(f).await.unwrap() }
    };
    assert_eq!(
        all(SessionFilter {
            workspace_id: Some(ws.id.clone()),
            ..Default::default()
        })
        .await
        .len(),
        3
    );
    assert_eq!(
        all(SessionFilter {
            project_id: Some(p2.id.clone()),
            ..Default::default()
        })
        .await
        .len(),
        2
    );
    assert_eq!(
        all(SessionFilter {
            status: Some(SessionStatus::Running),
            ..Default::default()
        })
        .await[0]
            .id,
        s1.id
    );
    assert_eq!(
        all(SessionFilter {
            trigger: Some(SessionTrigger::Schedule),
            ..Default::default()
        })
        .await
        .len(),
        0
    );
    assert_eq!(
        all(SessionFilter {
            limit: Some(2),
            ..Default::default()
        })
        .await
        .len(),
        2
    );
    assert_eq!(
        all(SessionFilter {
            limit: Some(2),
            offset: Some(2),
            ..Default::default()
        })
        .await
        .len(),
        1
    );
    assert_eq!(
        all(SessionFilter {
            offset: Some(1),
            ..Default::default()
        })
        .await
        .len(),
        2
    );

    // Archive and restore.
    db.archive_session(&s2.id).await.unwrap();
    assert_eq!(all(SessionFilter::default()).await.len(), 2);
    let archived = all(SessionFilter {
        archived: Some(true),
        ..Default::default()
    })
    .await;
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].id, s2.id);
    db.unarchive_session(&s2.id).await.unwrap();
    assert_eq!(all(SessionFilter::default()).await.len(), 3);

    // Usage adds up.
    db.add_session_usage(&s1.id, 0.5, 10, 20).await.unwrap();
    let used = db.add_session_usage(&s1.id, 0.25, 1, 2).await.unwrap();
    assert!((used.cost_usd - 0.75).abs() < 1e-9);
    assert_eq!((used.tokens_in, used.tokens_out), (11, 22));

    // Prompts.
    db.add_session_prompt(&s1.id, &alice.id, PromptKind::Prompt, "a")
        .await
        .unwrap();
    db.add_session_prompt(&s1.id, &bob.id, PromptKind::Steer, "b")
        .await
        .unwrap();
    let prompts = db.list_session_prompts(&s1.id).await.unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].text, "a");
    assert_eq!(prompts[1].user_id, bob.id);
    assert_eq!(prompts[1].kind, PromptKind::Steer);

    // Deleting a worktree row keeps the session.
    sqlx::query("DELETE FROM worktrees WHERE id = ?")
        .bind(&wt.id)
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(
        db.get_session(&s3.id).await.unwrap().unwrap().worktree_id,
        None
    );

    // Deleting a session deletes its prompts. A user with prompts stays.
    assert!(matches!(
        db.delete_user(&bob.id).await,
        Err(DbError::Conflict(_))
    ));
    db.delete_session(&s1.id).await.unwrap();
    assert!(db.list_session_prompts(&s1.id).await.unwrap().is_empty());
    assert!(matches!(
        db.delete_session(&s1.id).await,
        Err(DbError::NotFound)
    ));
}

#[tokio::test]
async fn schedules_and_runs() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let ws2 = workspace(&db, "work", &alice).await;
    let p = project(&db, &ws, "app").await;
    let foreign = project(&db, &ws2, "app").await;

    // A project of another workspace is refused.
    assert!(matches!(
        db.create_schedule(new_schedule(&ws, Some(&foreign), &alice))
            .await,
        Err(DbError::Conflict(_))
    ));
    let s = db
        .create_schedule(new_schedule(&ws, Some(&p), &alice))
        .await
        .unwrap();
    let late = db
        .create_schedule(NewSchedule {
            next_run_at: Some("2026-12-01T00:00:00.000Z".into()),
            name: "late".into(),
            ..new_schedule(&ws, None, &alice)
        })
        .await
        .unwrap();
    let off = db
        .create_schedule(NewSchedule {
            enabled: false,
            next_run_at: None,
            name: "off".into(),
            ..new_schedule(&ws, None, &alice)
        })
        .await
        .unwrap();
    assert_eq!(db.get_schedule(&s.id).await.unwrap().unwrap(), s);

    let list = |f: ScheduleFilter| {
        let db = db.clone();
        async move { db.list_schedules(f).await.unwrap() }
    };
    let all = list(ScheduleFilter {
        workspace_id: Some(ws.id.clone()),
        ..Default::default()
    })
    .await;
    assert_eq!(
        all.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        vec![s.id.clone(), late.id.clone(), off.id.clone()]
    );
    let due = list(ScheduleFilter {
        enabled: Some(true),
        due_before: Some("2026-11-30T00:00:00.000Z".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, s.id);
    assert_eq!(
        list(ScheduleFilter {
            project_id: Some(p.id.clone()),
            ..Default::default()
        })
        .await
        .len(),
        1
    );

    // Update.
    let u = db
        .update_schedule(
            &s.id,
            UpdateSchedule {
                name: Some("renamed".into()),
                project_id: Some(None),
                overlap: Some(Overlap::Queue),
                next_run_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(u.name, "renamed");
    assert_eq!(u.project_id, None);
    assert_eq!(u.overlap, Overlap::Queue);
    assert_eq!(u.next_run_at, None);
    assert!(matches!(
        db.update_schedule(
            &s.id,
            UpdateSchedule {
                project_id: Some(Some(foreign.id.clone())),
                ..Default::default()
            }
        )
        .await,
        Err(DbError::Conflict(_))
    ));
    assert!(matches!(
        db.update_schedule("nope", UpdateSchedule::default()).await,
        Err(DbError::NotFound)
    ));

    // Claim: the first caller wins. The second gets None.
    let planned = "2026-12-01T00:00:00.000Z";
    let next = "2026-12-02T00:00:00.000Z";
    let run = db
        .claim_schedule_run(&late.id, planned, Some(next))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.planned_at, planned);
    assert!(
        db.claim_schedule_run(&late.id, planned, Some(next))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db.get_schedule(&late.id)
            .await
            .unwrap()
            .unwrap()
            .next_run_at
            .as_deref(),
        Some(next)
    );
    // A disabled schedule is not claimed.
    assert!(
        db.claim_schedule_run(&off.id, planned, None)
            .await
            .unwrap()
            .is_none()
    );

    // Link the run, the session and the schedule.
    let session = db
        .create_session(NewSession {
            trigger: SessionTrigger::Schedule,
            schedule_run_id: Some(run.id.clone()),
            ..new_session(&p, &alice)
        })
        .await
        .unwrap();
    let run = db
        .update_schedule_run(
            &run.id,
            UpdateScheduleRun {
                session_id: Some(Some(session.id.clone())),
                started_at: Some(Some("2026-12-01T00:00:01.000Z".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(run.session_id.as_deref(), Some(session.id.as_str()));
    assert_eq!(
        db.list_schedule_runs(&late.id, true, None)
            .await
            .unwrap()
            .len(),
        1
    );
    let run = db
        .update_schedule_run(
            &run.id,
            UpdateScheduleRun {
                finished_at: Some(Some("2026-12-01T00:05:00.000Z".into())),
                outcome: Some(Some("ok".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(run.outcome.as_deref(), Some("ok"));
    assert_eq!(
        db.list_schedule_runs(&late.id, true, None)
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        db.list_schedule_runs(&late.id, false, Some(5))
            .await
            .unwrap()
            .len(),
        1
    );
    let manual = db
        .create_schedule_run(&late.id, "2026-12-01T12:00:00.000Z")
        .await
        .unwrap();
    assert_eq!(
        db.list_schedule_runs(&late.id, false, None).await.unwrap()[0].id,
        manual.id
    );
    assert!(db.get_schedule_run(&manual.id).await.unwrap().is_some());

    // Deleting the schedule deletes the runs and keeps the session.
    db.delete_schedule(&late.id).await.unwrap();
    assert!(db.get_schedule_run(&run.id).await.unwrap().is_none());
    let kept = db.get_session(&session.id).await.unwrap().unwrap();
    assert_eq!(kept.schedule_run_id, None);
    assert!(matches!(
        db.delete_schedule(&late.id).await,
        Err(DbError::NotFound)
    ));
}

#[tokio::test]
async fn claim_is_safe_with_concurrent_callers() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("perry.db"), key()).await.unwrap();
    db.migrate().await.unwrap();
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let s = db
        .create_schedule(new_schedule(&ws, None, &alice))
        .await
        .unwrap();
    let planned = s.next_run_at.clone().unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let db = db.clone();
        let id = s.id.clone();
        let planned = planned.clone();
        tasks.push(tokio::spawn(async move {
            db.claim_schedule_run(&id, &planned, Some("2026-11-30T03:00:00.000Z"))
                .await
        }));
    }
    let mut won = 0;
    for t in tasks {
        if let Ok(Ok(Some(_))) = t.await {
            won += 1;
        }
    }
    assert_eq!(won, 1);
    assert_eq!(
        db.list_schedule_runs(&s.id, false, None)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn config_files() {
    let db = db().await;
    let admin = user(&db, "root", true).await;
    let ws = workspace(&db, "home", &admin).await;
    let g = db
        .put_config_file(ConfigScope::Global, None, "AGENTS.md", "v1", &admin.id)
        .await
        .unwrap();
    // Replace keeps the ID.
    let g2 = db
        .put_config_file(ConfigScope::Global, None, "AGENTS.md", "v2", &admin.id)
        .await
        .unwrap();
    assert_eq!(g.id, g2.id);
    assert_eq!(g2.content, "v2");
    // Same path in the workspace layer is another file.
    let w = db
        .put_config_file(
            ConfigScope::Workspace,
            Some(&ws.id),
            "AGENTS.md",
            "w",
            &admin.id,
        )
        .await
        .unwrap();
    assert_ne!(w.id, g.id);
    let w2 = db
        .put_config_file(
            ConfigScope::Workspace,
            Some(&ws.id),
            "AGENTS.md",
            "w2",
            &admin.id,
        )
        .await
        .unwrap();
    assert_eq!(w.id, w2.id);
    db.put_config_file(
        ConfigScope::Global,
        None,
        "a/settings.json",
        "{}",
        &admin.id,
    )
    .await
    .unwrap();
    assert_eq!(
        db.get_config_file(ConfigScope::Global, None, "AGENTS.md")
            .await
            .unwrap()
            .unwrap()
            .content,
        "v2"
    );
    assert!(
        db.get_config_file(ConfigScope::Workspace, Some(&ws.id), "nope")
            .await
            .unwrap()
            .is_none()
    );
    let global = db
        .list_config_files(ConfigScope::Global, None)
        .await
        .unwrap();
    assert_eq!(
        global.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec!["AGENTS.md", "a/settings.json"]
    );
    assert_eq!(
        db.list_config_files(ConfigScope::Workspace, Some(&ws.id))
            .await
            .unwrap()
            .len(),
        1
    );
    // A global file with a workspace, or a workspace file without one, breaks the check.
    assert!(matches!(
        db.put_config_file(ConfigScope::Global, Some(&ws.id), "x", "", &admin.id)
            .await,
        Err(DbError::Conflict(_))
    ));
    assert!(matches!(
        db.put_config_file(ConfigScope::Workspace, None, "x", "", &admin.id)
            .await,
        Err(DbError::Conflict(_))
    ));
    db.delete_config_file(ConfigScope::Global, None, "AGENTS.md")
        .await
        .unwrap();
    assert!(matches!(
        db.delete_config_file(ConfigScope::Global, None, "AGENTS.md")
            .await,
        Err(DbError::NotFound)
    ));
    // Workspace delete removes its files.
    db.delete_workspace(&ws.id).await.unwrap();
    assert!(
        db.list_config_files(ConfigScope::Workspace, Some(&ws.id))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn secrets_round_trip_and_scopes() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;

    let m = db
        .put_secret(SecretScope::Workspace, Some(&ws.id), "API_KEY", b"s3cret")
        .await
        .unwrap();
    assert_eq!(
        db.get_secret_value(SecretScope::Workspace, Some(&ws.id), "API_KEY")
            .await
            .unwrap()
            .unwrap(),
        b"s3cret"
    );
    // The plaintext is not in the table.
    let stored: Vec<u8> = sqlx::query_scalar("SELECT value_encrypted FROM secrets WHERE id = ?")
        .bind(&m.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert!(!stored.windows(6).any(|w| w == b"s3cret"));
    // Replace keeps the ID and uses a new nonce.
    let m2 = db
        .put_secret(SecretScope::Workspace, Some(&ws.id), "API_KEY", b"s3cret")
        .await
        .unwrap();
    assert_eq!(m.id, m2.id);
    let stored2: Vec<u8> = sqlx::query_scalar("SELECT value_encrypted FROM secrets WHERE id = ?")
        .bind(&m.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_ne!(stored, stored2);

    // The scopes are separate namespaces.
    db.put_secret(SecretScope::Global, None, "API_KEY", b"g")
        .await
        .unwrap();
    db.put_secret(SecretScope::User, Some(&alice.id), "API_KEY", b"u")
        .await
        .unwrap();
    assert_eq!(
        db.get_secret_value(SecretScope::Global, None, "API_KEY")
            .await
            .unwrap()
            .unwrap(),
        b"g"
    );
    assert_eq!(
        db.get_secret_value(SecretScope::User, Some(&alice.id), "API_KEY")
            .await
            .unwrap()
            .unwrap(),
        b"u"
    );
    assert!(
        db.get_secret_value(SecretScope::Global, None, "other")
            .await
            .unwrap()
            .is_none()
    );
    // Global secret updates stay one row.
    db.put_secret(SecretScope::Global, None, "API_KEY", b"g2")
        .await
        .unwrap();
    assert_eq!(
        db.list_secrets(SecretScope::Global, None)
            .await
            .unwrap()
            .len(),
        1
    );

    // Bad owners.
    assert!(matches!(
        db.put_secret(SecretScope::Global, Some(&ws.id), "x", b"")
            .await,
        Err(DbError::InvalidData(_))
    ));
    assert!(matches!(
        db.put_secret(SecretScope::Workspace, None, "x", b"").await,
        Err(DbError::InvalidData(_))
    ));
    assert!(matches!(
        db.put_secret(SecretScope::Workspace, Some("ghost"), "x", b"")
            .await,
        Err(DbError::Conflict(_))
    ));
    // A user ID is not a workspace ID.
    assert!(matches!(
        db.put_secret(SecretScope::Workspace, Some(&alice.id), "x", b"")
            .await,
        Err(DbError::Conflict(_))
    ));

    let list = db
        .list_secrets(SecretScope::Workspace, Some(&ws.id))
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "API_KEY");
    db.delete_secret(SecretScope::Workspace, Some(&ws.id), "API_KEY")
        .await
        .unwrap();
    assert!(matches!(
        db.delete_secret(SecretScope::Workspace, Some(&ws.id), "API_KEY")
            .await,
        Err(DbError::NotFound)
    ));

    // Deleting an owner deletes its secrets.
    db.put_secret(SecretScope::Workspace, Some(&ws.id), "K", b"v")
        .await
        .unwrap();
    db.delete_workspace(&ws.id).await.unwrap();
    assert!(
        db.list_secrets(SecretScope::Workspace, Some(&ws.id))
            .await
            .unwrap()
            .is_empty()
    );
    let bob = user(&db, "bob", false).await;
    db.put_secret(SecretScope::User, Some(&bob.id), "K", b"v")
        .await
        .unwrap();
    db.delete_user(&bob.id).await.unwrap();
    assert!(
        db.list_secrets(SecretScope::User, Some(&bob.id))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn secrets_fail_with_wrong_key_or_changed_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("perry.db");
    let db = Db::open(&path, key()).await.unwrap();
    db.migrate().await.unwrap();
    db.put_secret(SecretScope::Global, None, "A", b"one")
        .await
        .unwrap();
    db.put_secret(SecretScope::Global, None, "B", b"two")
        .await
        .unwrap();

    // Swap the ciphertext of A into B: the associated data does not match.
    sqlx::query(
        "UPDATE secrets SET value_encrypted = (SELECT value_encrypted FROM secrets WHERE name = 'A')
         WHERE name = 'B'",
    )
    .execute(db.pool())
    .await
    .unwrap();
    assert!(matches!(
        db.get_secret_value(SecretScope::Global, None, "B").await,
        Err(DbError::Crypto(_))
    ));
    // Rename: the associated data does not match.
    sqlx::query("UPDATE secrets SET name = 'C' WHERE name = 'A'")
        .execute(db.pool())
        .await
        .unwrap();
    assert!(matches!(
        db.get_secret_value(SecretScope::Global, None, "C").await,
        Err(DbError::Crypto(_))
    ));
    // Tamper with one byte.
    db.put_secret(SecretScope::Global, None, "T", b"three")
        .await
        .unwrap();
    let mut stored: Vec<u8> =
        sqlx::query_scalar("SELECT value_encrypted FROM secrets WHERE name = 'T'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    let last = stored.len() - 1;
    stored[last] ^= 1;
    sqlx::query("UPDATE secrets SET value_encrypted = ? WHERE name = 'T'")
        .bind(&stored)
        .execute(db.pool())
        .await
        .unwrap();
    assert!(matches!(
        db.get_secret_value(SecretScope::Global, None, "T").await,
        Err(DbError::Crypto(_))
    ));
    // A short blob is refused.
    sqlx::query("UPDATE secrets SET value_encrypted = x'0102' WHERE name = 'T'")
        .execute(db.pool())
        .await
        .unwrap();
    assert!(matches!(
        db.get_secret_value(SecretScope::Global, None, "T").await,
        Err(DbError::Crypto(_))
    ));
    db.close().await;

    // Another key cannot read the data.
    let other = Db::open(&path, SecretsKey::from_slice(&[9u8; 32]).unwrap())
        .await
        .unwrap();
    other.migrate().await.unwrap();
    other
        .put_secret(SecretScope::Global, None, "W", b"w")
        .await
        .unwrap();
    other.close().await;
    let db = Db::open(&path, key()).await.unwrap();
    assert!(matches!(
        db.get_secret_value(SecretScope::Global, None, "W").await,
        Err(DbError::Crypto(_))
    ));
}

#[test]
fn secrets_key_rules() {
    assert!(SecretsKey::from_slice(&[0u8; 31]).is_err());
    assert!(SecretsKey::from_slice(&[0u8; 33]).is_err());
    assert!(SecretsKey::from_slice(&[0u8; 32]).is_ok());
    assert!(SecretsKey::from_hex(&"ab".repeat(32)).is_ok());
    assert!(SecretsKey::from_hex(&"ab".repeat(31)).is_err());
    assert!(SecretsKey::from_hex(&"zz".repeat(32)).is_err());
    assert_eq!(format!("{:?}", key()), "SecretsKey(<redacted>)");
}

#[tokio::test]
async fn access_rules() {
    let db = db().await;
    let admin = user(&db, "root", true).await;
    let owner = user(&db, "owner", false).await;
    let editor = user(&db, "editor", false).await;
    let viewer = user(&db, "viewer", false).await;
    let outsider = user(&db, "outsider", false).await;
    let ws = workspace(&db, "home", &owner).await;
    db.add_member(&ws.id, &editor.id, Role::Editor, &owner.id)
        .await
        .unwrap();
    db.add_member(&ws.id, &viewer.id, Role::Viewer, &owner.id)
        .await
        .unwrap();

    assert_eq!(
        db.member_role(&owner.id, &ws.id).await.unwrap(),
        Some(Role::Owner)
    );
    assert_eq!(
        db.member_role(&editor.id, &ws.id).await.unwrap(),
        Some(Role::Editor)
    );
    assert_eq!(
        db.member_role(&viewer.id, &ws.id).await.unwrap(),
        Some(Role::Viewer)
    );
    assert_eq!(db.member_role(&outsider.id, &ws.id).await.unwrap(), None);
    assert_eq!(db.member_role(&admin.id, &ws.id).await.unwrap(), None);

    use Action::*;
    // (action, owner, editor, viewer, outsider, admin)
    let table = [
        (View, true, true, true, false, true),
        (UseSessions, true, true, false, false, true),
        (ManageProjects, true, true, false, false, true),
        (ManageSchedules, true, true, false, false, true),
        (ManageWorkspaceConfig, true, true, false, false, true),
        (ManageMembers, true, false, false, false, true),
        (ManageSecrets, true, false, false, false, true),
        (DeleteWorkspace, true, false, false, false, true),
    ];
    for (action, o, e, v, x, a) in table {
        for (who, want) in [
            (&owner, o),
            (&editor, e),
            (&viewer, v),
            (&outsider, x),
            (&admin, a),
        ] {
            let got = db.can(&who.id, action, Some(&ws.id)).await.unwrap();
            assert_eq!(got, want, "{:?} for {}", action, who.id);
        }
        // Without a workspace nobody passes a workspace action.
        assert!(!db.can(&owner.id, action, None).await.unwrap());
        assert!(!db.can(&admin.id, action, None).await.unwrap());
    }
    // Instance-level actions: admin only, even for a workspace owner.
    for action in [EditGlobalConfig, CreateWorkspaceForOthers] {
        assert!(db.can(&admin.id, action, None).await.unwrap());
        assert!(!db.can(&owner.id, action, Some(&ws.id)).await.unwrap());
        assert!(!db.can(&owner.id, action, None).await.unwrap());
    }
    // Unknown user: nothing is allowed.
    assert!(!db.can("ghost", View, Some(&ws.id)).await.unwrap());
    // An unknown workspace: a normal user has no role.
    assert!(!db.can(&owner.id, View, Some("ghost")).await.unwrap());
    // The pure role table agrees.
    assert!(role_allows(Role::Editor, ManageSchedules));
    assert!(!role_allows(Role::Editor, ManageMembers));
    assert!(!role_allows(Role::Owner, EditGlobalConfig));
}

#[tokio::test]
async fn enum_columns_reject_bad_text() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let result = sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role, added_by, added_at)
         VALUES (?, ?, 'boss', ?, 'x')",
    )
    .bind(&ws.id)
    .bind("u")
    .bind(&alice.id)
    .execute(db.pool())
    .await;
    assert!(result.is_err());
    assert_eq!(
        "follow_up".parse::<PromptKind>().unwrap(),
        PromptKind::FollowUp
    );
    assert!("nope".parse::<PromptKind>().is_err());
    assert_eq!(SessionStatus::WaitingUi.to_string(), "waiting_ui");
}

#[test]
fn time_format_is_fixed() {
    let t = now();
    assert_eq!(t.len(), 24);
    assert!(t.ends_with('Z'));
    assert_eq!(new_id().len(), 36);
}

#[tokio::test]
async fn last_owner_cannot_be_deleted() {
    let db = db().await;
    let a = user(&db, "a", false).await;
    let b = user(&db, "b", false).await;
    let ws = workspace(&db, "home", &a).await;
    db.add_member(&ws.id, &b.id, Role::Owner, &a.id)
        .await
        .unwrap();
    db.update_member_role(&ws.id, &a.id, Role::Viewer)
        .await
        .unwrap();
    // `b` is now the only owner member. `a` stays in `owner_id`.
    assert!(matches!(
        db.delete_user(&b.id).await,
        Err(DbError::Conflict(_))
    ));
    assert_eq!(
        db.member_role(&b.id, &ws.id).await.unwrap(),
        Some(Role::Owner)
    );
    // A non-owner member can leave.
    let c = user(&db, "c", false).await;
    db.add_member(&ws.id, &c.id, Role::Editor, &a.id)
        .await
        .unwrap();
    db.delete_user(&c.id).await.unwrap();
}

#[tokio::test]
async fn runs_and_sessions_must_match_workspace() {
    let db = db().await;
    let a = user(&db, "a", false).await;
    let ws1 = workspace(&db, "one", &a).await;
    let ws2 = workspace(&db, "two", &a).await;
    let p1 = project(&db, &ws1, "app").await;
    let p1b = project(&db, &ws1, "lib").await;
    let p2 = project(&db, &ws2, "app").await;
    let sched = db
        .create_schedule(new_schedule(&ws1, Some(&p1), &a))
        .await
        .unwrap();
    let run = db
        .create_schedule_run(&sched.id, "2026-11-29T03:00:00.000Z")
        .await
        .unwrap();

    // A session of another workspace or project cannot use the run.
    for bad in [&p2, &p1b] {
        let r = db
            .create_session(NewSession {
                schedule_run_id: Some(run.id.clone()),
                ..new_session(bad, &a)
            })
            .await;
        assert!(matches!(r, Err(DbError::Conflict(_))));
    }
    assert!(matches!(
        db.create_session(NewSession {
            schedule_run_id: Some("ghost".into()),
            ..new_session(&p1, &a)
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    let s1 = db
        .create_session(NewSession {
            trigger: SessionTrigger::Schedule,
            schedule_run_id: Some(run.id.clone()),
            ..new_session(&p1, &a)
        })
        .await
        .unwrap();
    let other = db.create_session(new_session(&p2, &a)).await.unwrap();
    let same_ws = db.create_session(new_session(&p1b, &a)).await.unwrap();
    for bad in [&other, &same_ws] {
        assert!(matches!(
            db.set_session_schedule_run(&bad.id, Some(&run.id)).await,
            Err(DbError::Conflict(_))
        ));
        assert!(matches!(
            db.update_schedule_run(
                &run.id,
                UpdateScheduleRun {
                    session_id: Some(Some(bad.id.clone())),
                    ..Default::default()
                }
            )
            .await,
            Err(DbError::Conflict(_))
        ));
    }
    // A session that links to another run is refused.
    let run2 = db
        .create_schedule_run(&sched.id, "2026-11-30T03:00:00.000Z")
        .await
        .unwrap();
    assert!(matches!(
        db.update_schedule_run(
            &run2.id,
            UpdateScheduleRun {
                session_id: Some(Some(s1.id.clone())),
                ..Default::default()
            }
        )
        .await,
        Err(DbError::Conflict(_))
    ));
    // The matching link works.
    db.update_schedule_run(
        &run.id,
        UpdateScheduleRun {
            session_id: Some(Some(s1.id.clone())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Clear the link of a session.
    assert_eq!(
        db.set_session_schedule_run(&s1.id, None)
            .await
            .unwrap()
            .schedule_run_id,
        None
    );
    db.delete_schedule_run(&run2.id).await.unwrap();
    assert!(matches!(
        db.delete_schedule_run(&run2.id).await,
        Err(DbError::NotFound)
    ));
}

#[tokio::test]
async fn admin_needs_a_workspace_for_workspace_actions() {
    let db = db().await;
    let admin = user(&db, "root", true).await;
    for action in [
        Action::View,
        Action::UseSessions,
        Action::ManageProjects,
        Action::ManageSchedules,
        Action::ManageWorkspaceConfig,
        Action::ManageMembers,
        Action::ManageSecrets,
        Action::DeleteWorkspace,
    ] {
        assert!(
            !db.can(&admin.id, action, None).await.unwrap(),
            "{action:?}"
        );
    }
    assert!(
        db.can(&admin.id, Action::EditGlobalConfig, None)
            .await
            .unwrap()
    );
    assert!(db.can(&admin.id, Action::View, Some("any")).await.unwrap());
}

#[tokio::test]
async fn prompt_lookup() {
    let db = db().await;
    let a = user(&db, "a", false).await;
    let ws = workspace(&db, "home", &a).await;
    let p = project(&db, &ws, "app").await;
    let s = db.create_session(new_session(&p, &a)).await.unwrap();
    let pr = db
        .add_session_prompt(&s.id, &a.id, PromptKind::FollowUp, "hi")
        .await
        .unwrap();
    assert_eq!(db.get_session_prompt(&pr.id).await.unwrap().unwrap(), pr);
    assert!(db.get_session_prompt("ghost").await.unwrap().is_none());
}

#[tokio::test]
async fn session_rev_rises_with_each_change_of_the_row() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let p = project(&db, &ws, "one").await;
    let s = db.create_session(new_session(&p, &alice)).await.unwrap();
    assert_eq!(s.rev, 0);

    // The row that `UPDATE ... RETURNING` gives already has the new `rev`.
    let a = db
        .update_session(
            &s.id,
            UpdateSession {
                status: Some(SessionStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(a.rev, 1);
    let b = db.record_run_end(&s.id).await.unwrap();
    assert_eq!(b.rev, 2);
    let c = db.record_ui_request(&s.id).await.unwrap();
    assert_eq!(c.rev, 3);
    let d = db.add_session_usage(&s.id, 0.5, 1, 2).await.unwrap();
    assert_eq!(d.rev, 4);
    db.add_session_prompt(&s.id, &alice.id, PromptKind::Prompt, "hi")
        .await
        .unwrap();
    assert_eq!(db.get_session(&s.id).await.unwrap().unwrap().rev, 5);
    let e = db.archive_session(&s.id).await.unwrap();
    assert_eq!(e.rev, 6);
    let f = db.unarchive_session(&s.id).await.unwrap();
    assert_eq!(f.rev, 7);
    // A read does not change it.
    assert_eq!(db.get_session(&s.id).await.unwrap().unwrap().rev, 7);
}

#[tokio::test]
async fn a_chat_has_no_project_and_the_rows_that_read_it_work() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "w", &alice).await;
    let p1 = project(&db, &ws, "p1").await;
    let chat = |ws: &Workspace| NewSession {
        workspace_id: ws.id.clone(),
        project_id: None,
        cwd: "/ws/chats/s-1".into(),
        ..new_session(&p1, &alice)
    };
    let c = db.create_session(chat(&ws)).await.unwrap();
    assert_eq!(c.project_id, None);
    assert_eq!(c.workspace_id, ws.id);
    let back = db.get_session(&c.id).await.unwrap().unwrap();
    assert_eq!(back.project_id, None);

    // A chat has no worktree. An unknown workspace is refused.
    assert!(matches!(
        db.create_session(NewSession {
            worktree_id: Some("w".into()),
            ..chat(&ws)
        })
        .await,
        Err(DbError::Conflict(_))
    ));
    assert!(matches!(
        db.create_session(NewSession {
            workspace_id: "nope".into(),
            ..chat(&ws)
        })
        .await,
        Err(DbError::NotFound)
    ));
    // A project of another workspace is refused.
    let ws2 = workspace(&db, "w2", &alice).await;
    assert!(matches!(
        db.create_session(NewSession {
            workspace_id: ws2.id.clone(),
            ..new_session(&p1, &alice)
        })
        .await,
        Err(DbError::Conflict(_))
    ));

    // The list of a workspace has the chat, and a project filter does not.
    let all = db
        .list_sessions(SessionFilter {
            workspace_id: Some(ws.id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(all.len(), 1);
    let none = db
        .list_sessions(SessionFilter {
            project_id: Some(p1.id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(none.is_empty());

    // A delegate of a chat inherits the missing project and the directory.
    let (d, _) = db
        .create_delegate_session(NewDelegateSession {
            parent_session_id: c.id.clone(),
            delegate_key: format!("{}/call-1", c.id),
            title: None,
            model: None,
        })
        .await
        .unwrap();
    assert_eq!(d.project_id, None);
    assert_eq!(d.cwd, "/ws/chats/s-1");

    db.delete_session(&d.id).await.unwrap();
}

/// Migration 0007 makes `sessions.project_id` nullable. The data from before stays: prompts,
/// marks, schedule runs and delegates. The foreign keys and the database stay sound, and
/// each connection of the pool takes a chat row.
#[tokio::test]
async fn migration_0007_makes_project_id_nullable_and_keeps_the_data() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    assert!(all.iter().any(|m| m.version == 7));
    old.migrations = std::borrow::Cow::Owned(all.into_iter().filter(|m| m.version <= 6).collect());
    old.run(db.pool()).await.unwrap();
    // A chat cannot exist yet.
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO schedules (id, workspace_id, project_id, name, cron, timezone, prompt, worktree_mode, overlap, catch_up, created_by, created_at)
         VALUES ('sc', 'w', 'p', 'n', '* * * * *', 'UTC', 'x', 'checkout', 'skip', 'skip', 'u', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, cost_usd)
         VALUES ('s1', 'w', 'p', '/p', 'u', 't', 't', 'schedule', 1.5)",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id, delegate_key)
         VALUES ('d1', 'w', 'p', '/p', 'u', 't', 't', 'delegate', 's1', 's1/call-1')",
        "INSERT INTO schedule_runs (id, schedule_id, session_id, planned_at) VALUES ('r1', 'sc', 's1', 't')",
        "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at) VALUES ('sp', 's1', 'u', 'prompt', 'hi', 't')",
        "INSERT INTO session_marks (user_id, session_id, seen_rev) VALUES ('u', 's1', 0)",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    let chat = "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at)
                VALUES (?, 'w', NULL, '/ws/chats/s-1', 'u', 't', 't')";
    assert!(
        sqlx::query(chat)
            .bind("c0")
            .execute(db.pool())
            .await
            .is_err()
    );

    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();

    let counts: (i64, i64, i64, i64, Option<String>, f64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM session_prompts), (SELECT COUNT(*) FROM session_marks),
                (SELECT COUNT(*) FROM sessions), (SELECT COUNT(*) FROM schedule_runs),
                (SELECT session_id FROM schedule_runs WHERE id = 'r1'),
                (SELECT cost_usd FROM sessions WHERE id = 's1')",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(counts, (1, 1, 2, 1, Some("s1".to_owned()), 1.5));
    let fk: Vec<(String,)> = sqlx::query_as("SELECT 'x' FROM pragma_foreign_key_check")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(fk.is_empty());
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    let sql: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'sessions'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(!sql.contains("project_id        TEXT NOT NULL"), "{sql}");
    assert!(
        sql.contains("'delegate'"),
        "the trigger check of 0004 stays"
    );

    // Every connection of the pool takes a chat row.
    let mut conns = Vec::new();
    for _ in 0..4 {
        conns.push(db.pool().acquire().await.unwrap());
    }
    for (n, conn) in conns.iter_mut().enumerate() {
        sqlx::query(chat)
            .bind(format!("c{}", n + 1))
            .execute(&mut **conn)
            .await
            .unwrap_or_else(|e| panic!("connection {n}: {e}"));
    }
    drop(conns);
    // A project delete removes the sessions of the project (and the delegate) and keeps chats.
    sqlx::query("DELETE FROM schedules")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM projects WHERE id = 'p'")
        .execute(db.pool())
        .await
        .unwrap();
    let left: Vec<String> = sqlx::query_scalar("SELECT id FROM sessions ORDER BY id")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert_eq!(left, vec!["c1", "c2", "c3", "c4"]);
}

/// Migration 0008 has a lower number than 0009. A database that has 0009 already (a build from
/// a branch that had it first) must still get 0008: sqlx applies each migration that is not in
/// its table, whatever the higher versions are. The data from before stays and `child_count`
/// is made from the rows.
#[tokio::test]
async fn migration_0008_applies_after_0009() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    assert!(all.iter().any(|m| m.version == 8));
    old.migrations = std::borrow::Cow::Owned(
        all.into_iter()
            .filter(|m| m.version != 8 && m.version < 10)
            .collect(),
    );
    old.run(db.pool()).await.unwrap();
    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(versions, vec![1, 2, 3, 4, 5, 6, 7, 9]);
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('s1', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id, delegate_key)
         VALUES ('d1', 'w', 'p', '/p', 'u', 't', 't', 'delegate', 's1', 's1/a')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id, delegate_key, archived_at)
         VALUES ('d2', 'w', 'p', '/p', 'u', 't', 't', 'delegate', 's1', 's1/b', 't')",
        "INSERT INTO session_prompts (id, session_id, user_id, kind, text, sent_at) VALUES ('sp', 's1', 'u', 'prompt', 'hi', 't')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    // The trigger value is not allowed before 0008.
    let side = "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id)
                VALUES (?, 'w', 'p', '/p', 'u', 't', 't', 'side_chat', 's1')";
    assert!(
        sqlx::query(side)
            .bind("x0")
            .execute(db.pool())
            .await
            .is_err()
    );

    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();

    let versions: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version")
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert_eq!(
        versions,
        vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 111, 112, 114, 129, 143, 149,
            155, 156, 158, 164, 166
        ]
    );
    let counts: Vec<(String, i64)> =
        sqlx::query_as("SELECT id, child_count FROM sessions ORDER BY id")
            .fetch_all(db.pool())
            .await
            .unwrap();
    // One active delegate counts. The archived one does not.
    assert_eq!(
        counts,
        vec![("d1".into(), 0), ("d2".into(), 0), ("s1".into(), 1)]
    );
    let prompts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_prompts")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(prompts, 1);
    let fk: Vec<(String,)> = sqlx::query_as("SELECT 'x' FROM pragma_foreign_key_check")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(fk.is_empty());
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    // Every connection of the pool takes the new trigger value.
    let mut conns = Vec::new();
    for _ in 0..4 {
        conns.push(db.pool().acquire().await.unwrap());
    }
    for (n, conn) in conns.iter_mut().enumerate() {
        sqlx::query(side)
            .bind(format!("x{}", n + 1))
            .execute(&mut **conn)
            .await
            .unwrap_or_else(|e| panic!("connection {n}: {e}"));
    }
    drop(conns);
    let count: i64 = sqlx::query_scalar("SELECT child_count FROM sessions WHERE id = 's1'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(count, 5);
}

async fn child_count(db: &Db, id: &str) -> (i64, i64) {
    let s = db.get_session(id).await.unwrap().unwrap();
    (s.child_count, s.rev)
}

/// The triggers keep `child_count` for every path: create, archive, restore and delete of a
/// child, and the delete of a parent with children. Each change raises `rev` of the parent.
#[tokio::test]
async fn child_count_follows_the_children_and_raises_the_parent_rev() {
    let db = db().await;
    let u = user(&db, "u", false).await;
    let ws = workspace(&db, "w", &u).await;
    let p = project(&db, &ws, "p").await;
    let parent = db.create_session(new_session(&p, &u)).await.unwrap();
    assert_eq!(child_count(&db, &parent.id).await.0, 0);

    let (delegate, _) = db
        .create_delegate_session(NewDelegateSession {
            parent_session_id: parent.id.clone(),
            delegate_key: format!("{}/a", parent.id),
            title: None,
            model: None,
        })
        .await
        .unwrap();
    let (c1, rev1) = child_count(&db, &parent.id).await;
    assert_eq!(c1, 1);
    let (side, created) = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: parent.id.clone(),
            created_by: u.id.clone(),
            client_request_id: Some("req-1".into()),
        })
        .await
        .unwrap();
    assert!(created);
    assert_eq!(side.trigger, SessionTrigger::SideChat);
    assert_eq!(side.parent_session_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(side.cwd, parent.cwd);
    assert_eq!(side.project_id, parent.project_id);
    assert!(side.worktree_id.is_none());
    let (c2, rev2) = child_count(&db, &parent.id).await;
    assert_eq!((c2, rev2 > rev1), (2, true));

    // The same client_request_id returns the same row, and the count stays.
    let (again, created) = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: parent.id.clone(),
            created_by: u.id.clone(),
            client_request_id: Some("req-1".into()),
        })
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(again.id, side.id);
    assert_eq!(child_count(&db, &parent.id).await.0, 2);

    // Archive, a second archive (no change), restore.
    db.archive_session(&side.id).await.unwrap();
    let (c3, rev3) = child_count(&db, &parent.id).await;
    assert_eq!((c3, rev3 > rev2), (1, true));
    db.archive_session(&side.id).await.unwrap();
    assert_eq!(child_count(&db, &parent.id).await, (1, rev3));
    db.unarchive_session(&side.id).await.unwrap();
    assert_eq!(child_count(&db, &parent.id).await.0, 2);
    // A delete of an archived child does not change the count. An active one does.
    db.archive_session(&side.id).await.unwrap();
    db.delete_session(&side.id).await.unwrap();
    assert_eq!(child_count(&db, &parent.id).await.0, 1);
    db.delete_session(&delegate.id).await.unwrap();
    assert_eq!(child_count(&db, &parent.id).await.0, 0);

    // A parent and a child cannot have a side chat; an archived parent has none either.
    let (side2, _) = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: parent.id.clone(),
            created_by: u.id.clone(),
            client_request_id: None,
        })
        .await
        .unwrap();
    let nested = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: side2.id.clone(),
            created_by: u.id.clone(),
            client_request_id: None,
        })
        .await;
    assert!(matches!(nested, Err(DbError::Conflict(_))));
    let nested = db
        .create_delegate_session(NewDelegateSession {
            parent_session_id: side2.id.clone(),
            delegate_key: format!("{}/x", side2.id),
            title: None,
            model: None,
        })
        .await;
    assert!(matches!(nested, Err(DbError::Conflict(_))));
    db.archive_session(&parent.id).await.unwrap();
    let late = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: parent.id.clone(),
            created_by: u.id.clone(),
            client_request_id: None,
        })
        .await;
    assert!(matches!(late, Err(DbError::Conflict(_))));
    let missing = db
        .create_side_chat_session(NewSideChatSession {
            parent_session_id: "nope".into(),
            created_by: u.id.clone(),
            client_request_id: None,
        })
        .await;
    assert!(matches!(missing, Err(DbError::NotFound)));

    // The delete of a parent removes its children, and the database stays sound.
    db.delete_session(&parent.id).await.unwrap();
    assert!(db.get_session(&side2.id).await.unwrap().is_none());
    let fk: Vec<(String,)> = sqlx::query_as("SELECT 'x' FROM pragma_foreign_key_check")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(fk.is_empty());
}

/// Migration 0010 adds `fork_entry_id`. The rows from before get NULL, and every pooled
/// connection can write the column.
#[tokio::test]
async fn migration_0010_adds_the_fork_point_and_keeps_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    old.migrations = std::borrow::Cow::Owned(all.into_iter().filter(|m| m.version < 10).collect());
    old.run(db.pool()).await.unwrap();
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('s1', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id)
         VALUES ('c1', 'w', 'p', '/p', 'u', 't', 't', 'side_chat', 's1')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();
    let side = db.get_session("c1").await.unwrap().unwrap();
    assert_eq!(side.fork_entry_id, None);
    assert_eq!(side.child_count, 0);
    assert_eq!(db.get_session("s1").await.unwrap().unwrap().child_count, 1);
    // Set, keep and clear the value. Do it from many tasks, so that each pooled connection
    // runs the statement.
    let set = |value: Option<Option<String>>| UpdateSession {
        fork_entry_id: value,
        ..Default::default()
    };
    let mut tasks = Vec::new();
    for i in 0..8 {
        let db = db.clone();
        tasks.push(tokio::spawn(async move {
            db.update_session(
                "c1",
                UpdateSession {
                    fork_entry_id: Some(Some(format!("e{i}"))),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        }));
    }
    for t in tasks {
        assert!(t.await.unwrap().fork_entry_id.is_some());
    }
    let kept = db.update_session("c1", set(None)).await.unwrap();
    assert!(kept.fork_entry_id.is_some(), "None keeps the value");
    let cleared = db.update_session("c1", set(Some(None))).await.unwrap();
    assert_eq!(cleared.fork_entry_id, None);
}

/// Migration 0011 made `session_merges`. WI-072 removes the merge back code but keeps the table
/// (no destructive migration), so old rows stay readable and a cascade still works.
#[tokio::test]
async fn the_session_merges_table_stays_after_the_merge_back_code_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    db.migrate().await.unwrap();
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('s1', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id)
         VALUES ('c1', 'w', 'p', '/p', 'u', 't', 't', 'side_chat', 's1')",
        "INSERT INTO session_merges (id, parent_session_id, side_chat_id, text, created_by, created_at, delivered_at)
         VALUES ('m1', 's1', 'c1', 'text', 'u', 't', 't')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    db.delete_session("c1").await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_merges")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(left, 0, "the cascade of the table still works");
}

/// Migration 0014 adds `session_links` (WI-072). A pair is unique, a repeated link gets the new
/// delivery id, the mark needs the right session and delivery, a refused delivery drops its rows,
/// and a delete of the target removes the link.
#[tokio::test]
async fn migration_0014_adds_session_links_and_the_link_rules() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    old.migrations = std::borrow::Cow::Owned(all.into_iter().filter(|m| m.version < 14).collect());
    old.run(db.pool()).await.unwrap();
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO projects (id, workspace_id, slug, name, path, created_at) VALUES ('p', 'w', 'p', 'P', '/p', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('a', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('b', 'w', 'p', '/p', 'u', 't', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at, trigger, parent_session_id)
         VALUES ('c', 'w', 'p', '/p', 'u', 't', 't', 'side_chat', 'a')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();
    assert!(db.list_links("b").await.unwrap().is_empty());

    let rev = |db: Db| async move { db.get_session("b").await.unwrap().unwrap().rev };
    let rev0 = rev(db.clone()).await;
    db.put_links("b", &["a".into(), "c".into()], "u", "d1")
        .await
        .unwrap();
    assert_eq!(rev(db.clone()).await, rev0 + 1);
    assert_eq!(db.list_links("b").await.unwrap().len(), 2);
    assert_eq!(db.undelivered_links("b").await.unwrap().len(), 2);

    // The mark needs the right session and the right delivery, and works once.
    assert!(!db.mark_links_delivered("a", "d1").await.unwrap());
    assert!(!db.mark_links_delivered("b", "other").await.unwrap());
    assert!(db.mark_links_delivered("b", "d1").await.unwrap());
    assert!(!db.mark_links_delivered("b", "d1").await.unwrap());
    assert!(db.undelivered_links("b").await.unwrap().is_empty());

    // A repeated link keeps one row, takes the new delivery id and is not delivered again yet.
    let previous = db.put_links("b", &["a".into()], "u", "d2").await.unwrap();
    assert_eq!(previous.len(), 1, "put_links returns the old row");
    assert_eq!(previous[0].delivery_id, "d1");
    let links = db.list_links("b").await.unwrap();
    assert_eq!(links.len(), 2);
    let again = links.iter().find(|l| l.target_session_id == "a").unwrap();
    assert_eq!(again.delivery_id, "d2");
    assert!(again.delivered_at.is_none());
    let other = links.iter().find(|l| l.target_session_id == "c").unwrap();
    assert!(
        other.delivered_at.is_some(),
        "the other link stays delivered"
    );

    // A refused delivery drops its rows and puts the old row back.
    assert_eq!(
        db.drop_links_of_delivery("b", "d2", &previous)
            .await
            .unwrap(),
        1
    );
    assert_eq!(db.drop_links_of_delivery("b", "d2", &[]).await.unwrap(), 0);
    let links = db.list_links("b").await.unwrap();
    assert_eq!(links.len(), 2);
    let back = links.iter().find(|l| l.target_session_id == "a").unwrap();
    assert_eq!(back.delivery_id, "d1");
    assert!(back.delivered_at.is_some(), "the old link is as it was");
    // A first-time link that is refused leaves nothing.
    let none = db.put_links("b", &["c".into()], "u", "d3").await;
    assert!(none.is_ok());
    let fresh = db.put_links("b", &["a".into()], "u", "d4").await.unwrap();
    assert_eq!(
        db.drop_links_of_delivery("b", "d4", &fresh).await.unwrap(),
        1
    );
    assert_eq!(db.list_links("b").await.unwrap().len(), 2);

    // Children: all of them, archived or not.
    db.archive_session("c").await.unwrap();
    assert_eq!(db.all_children("a").await.unwrap().len(), 1);

    // A delete of the target removes the link. A delete of the session removes the rest.
    db.delete_session("c").await.unwrap();
    let left = db.list_links("b").await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].target_session_id, "a");
    db.delete_session("b").await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_links")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

/// Migration 0012 adds `forked_from` (WI-064). The rows from before get NULL. Set, keep and clear.
#[tokio::test]
async fn migration_0012_adds_forked_from_and_keeps_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("perry.db"), key()).await.unwrap();
    let mut old = sqlx::migrate!("./migrations");
    let all = old.migrations.to_vec();
    old.migrations = std::borrow::Cow::Owned(all.into_iter().filter(|m| m.version < 12).collect());
    old.run(db.pool()).await.unwrap();
    for sql in [
        "INSERT INTO users (id, oidc_issuer, oidc_sub, created_at, last_seen_at) VALUES ('u', 'i', 's', 't', 't')",
        "INSERT INTO workspaces (id, slug, name, owner_id, created_at) VALUES ('w', 'w', 'W', 'u', 't')",
        "INSERT INTO sessions (id, workspace_id, project_id, cwd, created_by, created_at, last_activity_at) VALUES ('s1', 'w', NULL, '/c', 'u', 't', 't')",
    ] {
        sqlx::query(sql).execute(db.pool()).await.unwrap();
    }
    let db = reopen(db, &dir.path().join("perry.db")).await;
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();
    assert_eq!(
        db.get_session("s1").await.unwrap().unwrap().forked_from,
        None
    );
    let set = |value: Option<Option<String>>| UpdateSession {
        forked_from: value,
        ..Default::default()
    };
    let row = db
        .update_session("s1", set(Some(Some("src".into()))))
        .await
        .unwrap();
    assert_eq!(row.forked_from.as_deref(), Some("src"));
    let row = db.update_session("s1", set(None)).await.unwrap();
    assert_eq!(
        row.forked_from.as_deref(),
        Some("src"),
        "None keeps the value"
    );
    let row = db.update_session("s1", set(Some(None))).await.unwrap();
    assert_eq!(row.forked_from, None);
}

#[tokio::test]
async fn panel_tabs_write_with_a_revision_and_go_with_the_session() {
    use super::PanelTabsWrite::{Conflict, Saved};
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    let p = project(&db, &ws, "one").await;
    let s = db.create_session(new_session(&p, &alice)).await.unwrap();
    // A session with no row has the empty list and revision 0.
    let first = db.get_panel_tabs(&s.id).await.unwrap();
    assert_eq!((first.tabs.as_str(), first.rev), ("[]", 0));
    // Two writers with revision 0: the first wins, the second gets the stored list.
    assert_eq!(db.put_panel_tabs(&s.id, "[1]", 0).await.unwrap(), Saved(1));
    match db.put_panel_tabs(&s.id, "[2]", 0).await.unwrap() {
        Conflict(stored) => assert_eq!((stored.tabs.as_str(), stored.rev), ("[1]", 1)),
        other => panic!("{other:?}"),
    }
    assert_eq!(db.put_panel_tabs(&s.id, "[3]", 1).await.unwrap(), Saved(2));
    assert!(matches!(
        db.put_panel_tabs(&s.id, "[4]", 1).await.unwrap(),
        Conflict(_)
    ));
    // A session that does not exist cannot get a list.
    assert!(db.put_panel_tabs("none", "[]", 0).await.is_err());
    // The list goes with the session.
    db.delete_session(&s.id).await.unwrap();
    let gone = db.get_panel_tabs(&s.id).await.unwrap();
    assert_eq!(gone.rev, 0);
}

/// Make a session in the state `status`, with one prompt (the turn).
async fn session_in(db: &Db, status: SessionStatus) -> (Workspace, Session) {
    let alice = user(db, "alice", false).await;
    let ws = workspace(db, "home", &alice).await;
    let p = project(db, &ws, "one").await;
    let s = db.create_session(new_session(&p, &alice)).await.unwrap();
    db.add_session_prompt(&s.id, &alice.id, PromptKind::Prompt, "work")
        .await
        .unwrap();
    let update = UpdateSession {
        status: Some(status),
        ..Default::default()
    };
    (ws, db.update_session(&s.id, update).await.unwrap())
}

#[tokio::test]
async fn migration_0112_adds_the_continue_columns_and_the_system_user() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let ws = workspace(&db, "home", &alice).await;
    assert!(ws.auto_continue, "the default is on");
    let off = db
        .update_workspace(
            &ws.id,
            UpdateWorkspace {
                auto_continue: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!off.auto_continue);
    // The system user exists for the FK of the prompts, and the lists do not show it.
    assert!(
        db.get_user("01900000-0000-7000-8000-000000000001")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(db.list_users().await.unwrap().len(), 1);
    assert!(db.search_users("Perry", 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_interruption_sets_stopped_and_the_record_in_one_step() {
    let db = db().await;
    let (_, s) = session_in(&db, SessionStatus::WaitingUi).await;
    let prompt = db.list_session_prompts(&s.id).await.unwrap().remove(0);
    let row = db
        .record_interruption(&s.id, "restart")
        .await
        .unwrap()
        .expect("recorded");
    assert_eq!(row.status, SessionStatus::Stopped);
    assert!(row.interrupted_at.is_some());
    assert_eq!(row.interrupt_reason.as_deref(), Some("restart"));
    assert_eq!(row.interrupted_turn_id.as_deref(), Some(prompt.id.as_str()));
    assert!(row.interrupted_waiting_ui);
    assert_eq!(row.continue_state.as_deref(), Some("pending"));
    // A second call finds a stopped session and changes nothing.
    assert!(
        db.record_interruption(&s.id, "restart")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn only_a_working_session_counts_as_interrupted() {
    let db = db().await;
    let (_, s) = session_in(&db, SessionStatus::Idle).await;
    assert!(
        db.record_interruption(&s.id, "restart")
            .await
            .unwrap()
            .is_none()
    );
    let row = db.get_session(&s.id).await.unwrap().unwrap();
    assert!(row.interrupted_at.is_none());
    // An archived session is not continued.
    let running = UpdateSession {
        status: Some(SessionStatus::Running),
        ..Default::default()
    };
    db.update_session(&s.id, running).await.unwrap();
    db.archive_session(&s.id).await.unwrap();
    assert!(
        db.record_interruption(&s.id, "restart")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_setting_off_makes_the_continue_manual() {
    let db = db().await;
    let (ws, s) = session_in(&db, SessionStatus::Running).await;
    db.update_workspace(
        &ws.id,
        UpdateWorkspace {
            auto_continue: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let row = db
        .record_interruption(&s.id, "restart")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.continue_state.as_deref(), Some("manual"));
    assert!(db.list_pending_continues(&ws.id).await.unwrap().is_empty());
    // The automatic claim refuses it. The button (manual) takes it.
    assert!(db.claim_continue(&s.id, false).await.unwrap().is_none());
    assert!(db.claim_continue(&s.id, true).await.unwrap().is_some());
}

#[tokio::test]
async fn a_claim_wins_once_and_a_stop_in_the_gap_is_manual() {
    let db = db().await;
    let (ws, s) = session_in(&db, SessionStatus::Running).await;
    db.record_interruption(&s.id, "unknown_session")
        .await
        .unwrap();
    assert_eq!(db.list_pending_continues(&ws.id).await.unwrap().len(), 1);
    let claimed = db.claim_continue(&s.id, false).await.unwrap().unwrap();
    assert_eq!(claimed.continue_state.as_deref(), Some("sent"));
    assert!(claimed.continued_at.is_some());
    assert!(db.claim_continue(&s.id, false).await.unwrap().is_none());
    // The session starts and works, then a new loss in the first 60 seconds: manual.
    for status in [SessionStatus::Idle, SessionStatus::Running] {
        let update = UpdateSession {
            status: Some(status),
            ..Default::default()
        };
        let row = db.update_session(&s.id, update).await.unwrap();
        assert!(row.interrupted_at.is_none(), "a start clears the record");
        assert!(row.continue_state.is_none());
        assert!(row.continued_at.is_some(), "the time stays");
    }
    let row = db
        .record_interruption(&s.id, "restart")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.continue_state.as_deref(), Some("manual"));
}

#[tokio::test]
async fn a_user_stop_cancels_the_continue() {
    let db = db().await;
    let (ws, s) = session_in(&db, SessionStatus::Running).await;
    db.record_interruption(&s.id, "restart").await.unwrap();
    let row = db.cancel_continue(&s.id).await.unwrap().unwrap();
    assert!(row.continue_state.is_none() && row.interrupted_at.is_none());
    assert!(db.list_pending_continues(&ws.id).await.unwrap().is_empty());
    assert!(db.claim_continue(&s.id, true).await.unwrap().is_none());
    assert!(db.cancel_continue(&s.id).await.unwrap().is_none());
}

fn import_of(link: Option<ImportLink>, key: &str, archived: bool) -> NewImport {
    NewImport {
        imported_from: Some(key.into()),
        imported_source: "{}".into(),
        pi_session_id: format!("pi-{key}"),
        pi_session_file: format!("/ws/sessions/{key}.jsonl"),
        created_at: "2026-11-01T10:00:00.000Z".into(),
        last_activity_at: "2026-11-01T11:00:00.000Z".into(),
        archived,
        link,
    }
}

/// An imported child has its links and the parent counts it (WI-130). The check of the link
/// refuses a parent that is a child, a parent in another project, a trigger that does not fit
/// and an active child of an archived parent.
#[tokio::test]
async fn an_imported_child_has_its_links_and_the_parent_counts_it() {
    let db = db().await;
    let u = user(&db, "u", false).await;
    let ws = workspace(&db, "w", &u).await;
    let p = project(&db, &ws, "p").await;
    let other = project(&db, &ws, "q").await;
    let root = db
        .create_imported_session(new_session(&p, &u), import_of(None, "root", false))
        .await
        .unwrap();
    assert_eq!(root.status, SessionStatus::Stopped);

    let with_trigger = |trigger| NewSession {
        trigger,
        ..new_session(&p, &u)
    };
    let delegate = db
        .create_imported_session(
            with_trigger(SessionTrigger::Delegate),
            import_of(
                Some(ImportLink::Delegate {
                    parent_session_id: root.id.clone(),
                    delegate_key: format!("{}/call-1", root.id),
                }),
                "delegate",
                false,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        delegate.parent_session_id.as_deref(),
        Some(root.id.as_str())
    );
    let key = format!("{}/call-1", root.id);
    assert_eq!(delegate.delegate_key.as_deref(), Some(key.as_str()));
    assert_eq!(delegate.trigger, SessionTrigger::Delegate);
    assert_eq!(child_count(&db, &root.id).await.0, 1);

    let side = db
        .create_imported_session(
            with_trigger(SessionTrigger::SideChat),
            import_of(
                Some(ImportLink::SideChat {
                    parent_session_id: root.id.clone(),
                    fork_entry_id: "0a0b0c0d".into(),
                }),
                "side",
                false,
            ),
        )
        .await
        .unwrap();
    assert_eq!(side.fork_entry_id.as_deref(), Some("0a0b0c0d"));
    assert_eq!(child_count(&db, &root.id).await.0, 2);

    // An archived child does not count.
    let archived = db
        .create_imported_session(
            with_trigger(SessionTrigger::SideChat),
            import_of(
                Some(ImportLink::SideChat {
                    parent_session_id: root.id.clone(),
                    fork_entry_id: "0a0b0c0d".into(),
                }),
                "side-archived",
                true,
            ),
        )
        .await
        .unwrap();
    assert!(archived.archived_at.is_some());
    assert_eq!(archived.status, SessionStatus::Stopped);
    assert_eq!(child_count(&db, &root.id).await.0, 2);

    // A fork is top-level and has no parent link, only `forked_from`.
    let fork = db
        .create_imported_session(
            new_session(&p, &u),
            import_of(
                Some(ImportLink::Fork {
                    forked_from: root.id.clone(),
                }),
                "fork",
                false,
            ),
        )
        .await
        .unwrap();
    assert_eq!(fork.forked_from.as_deref(), Some(root.id.as_str()));
    assert!(fork.parent_session_id.is_none());
    assert_eq!(child_count(&db, &root.id).await.0, 2);

    // A child cannot be a parent.
    let nested = db
        .create_imported_session(
            with_trigger(SessionTrigger::SideChat),
            import_of(
                Some(ImportLink::SideChat {
                    parent_session_id: delegate.id.clone(),
                    fork_entry_id: "0a0b0c0d".into(),
                }),
                "nested",
                false,
            ),
        )
        .await;
    assert!(matches!(nested, Err(DbError::Conflict(_))), "{nested:?}");
    // A parent in another project is refused.
    let wrong_project = db
        .create_imported_session(
            NewSession {
                trigger: SessionTrigger::Delegate,
                ..new_session(&other, &u)
            },
            import_of(
                Some(ImportLink::Delegate {
                    parent_session_id: root.id.clone(),
                    delegate_key: format!("{}/call-2", root.id),
                }),
                "wrong-project",
                false,
            ),
        )
        .await;
    assert!(
        matches!(wrong_project, Err(DbError::Conflict(_))),
        "{wrong_project:?}"
    );
    // The trigger must fit the link.
    let wrong_trigger = db
        .create_imported_session(
            with_trigger(SessionTrigger::Manual),
            import_of(
                Some(ImportLink::Delegate {
                    parent_session_id: root.id.clone(),
                    delegate_key: format!("{}/call-3", root.id),
                }),
                "wrong-trigger",
                false,
            ),
        )
        .await;
    assert!(
        matches!(wrong_trigger, Err(DbError::Conflict(_))),
        "{wrong_trigger:?}"
    );
    // A missing parent is not found.
    let missing = db
        .create_imported_session(
            with_trigger(SessionTrigger::Delegate),
            import_of(
                Some(ImportLink::Delegate {
                    parent_session_id: "nobody".into(),
                    delegate_key: "nobody/call".into(),
                }),
                "missing",
                false,
            ),
        )
        .await;
    assert!(matches!(missing, Err(DbError::NotFound)), "{missing:?}");

    // An archived parent has no active child, but it can have an archived one. A fork of an
    // archived parent is fine.
    let old = db
        .create_imported_session(new_session(&p, &u), import_of(None, "old", true))
        .await
        .unwrap();
    let side_of = |key: &str, archived| {
        (
            with_trigger(SessionTrigger::SideChat),
            import_of(
                Some(ImportLink::SideChat {
                    parent_session_id: old.id.clone(),
                    fork_entry_id: "0a0b0c0d".into(),
                }),
                key,
                archived,
            ),
        )
    };
    let (new, import) = side_of("old-active", false);
    let active = db.create_imported_session(new, import).await;
    assert!(matches!(active, Err(DbError::Conflict(_))), "{active:?}");
    let (new, import) = side_of("old-archived", true);
    db.create_imported_session(new, import).await.unwrap();
    db.create_imported_session(
        new_session(&p, &u),
        import_of(
            Some(ImportLink::Fork {
                forked_from: old.id.clone(),
            }),
            "old-fork",
            false,
        ),
    )
    .await
    .unwrap();
    assert_eq!(child_count(&db, &old.id).await.0, 0);
    // A failed insert leaves nothing: the same identity can import again.
    let again = db
        .get_session_by_imported_from(&ws.id, "old-active")
        .await
        .unwrap();
    assert!(again.is_none());
}

// ---- workspace links (WI-143) ----

#[tokio::test]
async fn a_workspace_link_is_one_row_for_a_pair_in_any_order() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let a = workspace(&db, "a", &alice).await;
    let b = workspace(&db, "b", &alice).await;
    let link = db
        .create_workspace_link(&a.id, &b.id, &alice.id)
        .await
        .unwrap();
    assert!(link.workspace_a < link.workspace_b);
    assert_eq!(link.other(&a.id), Some(b.id.as_str()));
    assert_eq!(link.other(&b.id), Some(a.id.as_str()));
    assert_eq!(link.other("x"), None);
    // The same pair again, in the other order, and the same workspace twice, are conflicts.
    for (x, y) in [(&a.id, &b.id), (&b.id, &a.id), (&a.id, &a.id)] {
        let err = db.create_workspace_link(x, y, &alice.id).await.unwrap_err();
        assert!(matches!(err, DbError::Conflict(_)), "{err:?}");
    }
    assert_eq!(
        db.find_workspace_link(&b.id, &a.id).await.unwrap().unwrap(),
        link
    );
    assert_eq!(
        db.list_workspace_links(&a.id).await.unwrap(),
        vec![link.clone()]
    );
    assert_eq!(
        db.list_workspace_links(&b.id).await.unwrap(),
        vec![link.clone()]
    );
    assert!(db.delete_workspace_link(&link.id).await.unwrap());
    assert!(!db.delete_workspace_link(&link.id).await.unwrap());
    assert!(
        db.find_workspace_link(&a.id, &b.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_deleted_workspace_takes_its_links_and_a_removed_link_keeps_the_record() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let a = workspace(&db, "a", &alice).await;
    let b = workspace(&db, "b", &alice).await;
    let c = workspace(&db, "c", &alice).await;
    let ab = db
        .create_workspace_link(&a.id, &b.id, &alice.id)
        .await
        .unwrap();
    let ac = db
        .create_workspace_link(&a.id, &c.id, &alice.id)
        .await
        .unwrap();
    let reserved = db
        .reserve_workspace_message(&ab.id, "s1", "s2", &alice.id)
        .await
        .unwrap();
    assert!(matches!(reserved, MessageReservation::Reserved(_)));
    // Remove the link: the record stays and the row loses the link id.
    db.delete_workspace_link(&ab.id).await.unwrap();
    assert_eq!(db.count_workspace_messages("s1").await.unwrap(), 1);
    let link_id: Option<String> =
        sqlx::query_scalar("SELECT link_id FROM workspace_messages WHERE from_session_id = 's1'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(link_id, None);
    // A removed link cannot admit a message.
    let err = db
        .reserve_workspace_message(&ab.id, "s1", "s2", &alice.id)
        .await
        .unwrap_err();
    assert!(matches!(err, DbError::Conflict(_)), "{err:?}");
    // The delete of a workspace removes its links.
    db.delete_workspace(&c.id).await.unwrap();
    assert!(db.get_workspace_link(&ac.id).await.unwrap().is_none());
}

#[tokio::test]
async fn the_rate_limit_counts_a_window_of_ten_minutes_for_a_session_and_for_a_link() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let a = workspace(&db, "a", &alice).await;
    let b = workspace(&db, "b", &alice).await;
    let link = db
        .create_workspace_link(&a.id, &b.id, &alice.id)
        .await
        .unwrap();
    // 20 old messages (11 minutes ago) do not count.
    let old = format_time(chrono::Utc::now() - chrono::Duration::minutes(11));
    for i in 0..20 {
        sqlx::query(
            "INSERT INTO workspace_messages (id, link_id, from_session_id, to_session_id, sent_by, created_at)
             VALUES (?, ?, 's1', 's2', ?, ?)",
        )
        .bind(format!("old{i}"))
        .bind(&link.id)
        .bind(&alice.id)
        .bind(&old)
        .execute(db.pool())
        .await
        .unwrap();
    }
    for _ in 0..MAX_MESSAGES_PER_SESSION {
        let r = db
            .reserve_workspace_message(&link.id, "s1", "s2", &alice.id)
            .await
            .unwrap();
        assert!(matches!(r, MessageReservation::Reserved(_)));
    }
    assert_eq!(
        db.reserve_workspace_message(&link.id, "s1", "s2", &alice.id)
            .await
            .unwrap(),
        MessageReservation::SessionLimit
    );
    // A release frees one place.
    let MessageReservation::Reserved(id) = db
        .reserve_workspace_message(&link.id, "s9", "s2", &alice.id)
        .await
        .unwrap()
    else {
        panic!("another session is not limited");
    };
    db.release_workspace_message(&id).await.unwrap();
    // The link limit: other senders fill the rest (the 20 of s1 and the 1 of s9 above count).
    let mut n = MAX_MESSAGES_PER_SESSION;
    let mut sender = 0;
    while n < MAX_MESSAGES_PER_LINK {
        let r = db
            .reserve_workspace_message(&link.id, &format!("t{}", sender / 20), "s2", &alice.id)
            .await
            .unwrap();
        assert!(matches!(r, MessageReservation::Reserved(_)), "{n}");
        n += 1;
        sender += 1;
    }
    assert_eq!(
        db.reserve_workspace_message(&link.id, "fresh", "s2", &alice.id)
            .await
            .unwrap(),
        MessageReservation::LinkLimit
    );
}

#[tokio::test]
async fn concurrent_reservations_never_pass_the_limit() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let a = workspace(&db, "a", &alice).await;
    let b = workspace(&db, "b", &alice).await;
    let link = db
        .create_workspace_link(&a.id, &b.id, &alice.id)
        .await
        .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..40 {
        let (db, link, user) = (db.clone(), link.id.clone(), alice.id.clone());
        tasks.push(tokio::spawn(async move {
            db.reserve_workspace_message(&link, "s1", "s2", &user).await
        }));
    }
    let mut reserved = 0;
    for task in tasks {
        if let Ok(MessageReservation::Reserved(_)) = task.await.unwrap() {
            reserved += 1;
        }
    }
    assert_eq!(reserved, MAX_MESSAGES_PER_SESSION);
    assert_eq!(
        db.count_workspace_messages("s1").await.unwrap(),
        MAX_MESSAGES_PER_SESSION
    );
}

#[tokio::test]
async fn the_last_prompt_user_skips_the_system_user() {
    let db = db().await;
    let alice = user(&db, "alice", false).await;
    let bob = user(&db, "bob", false).await;
    let ws = workspace(&db, "a", &alice).await;
    let p = project(&db, &ws, "p").await;
    let s = db.create_session(new_session(&p, &alice)).await.unwrap();
    assert_eq!(db.last_prompt_user(&s.id).await.unwrap(), None);
    db.add_session_prompt(&s.id, &alice.id, PromptKind::Prompt, "one")
        .await
        .unwrap();
    db.add_session_prompt(&s.id, &bob.id, PromptKind::Prompt, "two")
        .await
        .unwrap();
    db.add_session_prompt(&s.id, SYSTEM_USER_ID, PromptKind::Prompt, "three")
        .await
        .unwrap();
    assert_eq!(db.last_prompt_user(&s.id).await.unwrap(), Some(bob.id));
}

// --- Lock tests (WI-145). They use a file database: `:memory:` has one connection only. ---

async fn file_db(dir: &tempfile::TempDir) -> Db {
    let db = Db::open(dir.path().join("perry.db"), key()).await.unwrap();
    db.migrate().await.unwrap();
    db
}

#[tokio::test]
async fn the_busy_timeout_is_long_enough_for_a_queue_of_writers() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_db(&dir).await;
    let ms: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(ms, BUSY_TIMEOUT.as_millis() as i64);
    assert!(BUSY_TIMEOUT >= Duration::from_secs(15));
}

/// A writer that reads first waits for the lock of another writer and then succeeds. The
/// wait is at `BEGIN IMMEDIATE`, before the first read, so no stale snapshot can exist.
#[tokio::test]
async fn a_read_then_write_transaction_waits_for_another_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_db(&dir).await;
    let u = user(&db, "u", false).await;
    let ws = workspace(&db, "w", &u).await;
    let p = project(&db, &ws, "p").await;

    // Connection A holds the write lock.
    let mut holder = db.begin_write().await.unwrap();
    sqlx::query("UPDATE users SET last_seen_at = 'held' WHERE id = ?")
        .bind(&u.id)
        .execute(&mut *holder)
        .await
        .unwrap();

    // Connection B makes a session: it reads the project, then it writes.
    let started = std::time::Instant::now();
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let writer = {
        let db = db.clone();
        let new = new_session(&p, &u);
        tokio::spawn(async move {
            reached_tx.send(()).unwrap();
            db.create_session(new).await
        })
    };
    // This is a smoke test of the whole path. The exact proof that the lock is taken at
    // `BEGIN` is `begin_write_takes_the_write_lock_at_once`.
    reached_rx.await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!writer.is_finished(), "the writer must wait for the lock");
    holder.commit().await.unwrap();

    let session = tokio::time::timeout(Duration::from_secs(20), writer)
        .await
        .expect("the writer must finish")
        .unwrap()
        .expect("the writer must not fail with a lock error");
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert!(db.get_session(&session.id).await.unwrap().is_some());
}

/// The import route makes a worktree row and a session row for each thread, while the
/// server writes other rows (heartbeats, prompts). No call may fail with a lock error.
#[tokio::test]
async fn imports_succeed_while_other_connections_write_in_a_loop() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_db(&dir).await;
    let u = user(&db, "u", false).await;
    let ws = workspace(&db, "w", &u).await;
    let p = project(&db, &ws, "p").await;
    let seed = db.create_session(new_session(&p, &u)).await.unwrap();

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut noise = Vec::new();
    for n in 0..3 {
        let db = db.clone();
        let stop = stop.clone();
        let (user_id, session_id) = (u.id.clone(), seed.id.clone());
        noise.push(tokio::spawn(async move {
            let mut writes = 0u32;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if n == 0 {
                    db.touch_user(&user_id).await.unwrap();
                } else {
                    db.add_session_prompt(&session_id, &user_id, PromptKind::Prompt, "hi")
                        .await
                        .unwrap();
                }
                writes += 1;
                tokio::task::yield_now().await;
            }
            writes
        }));
    }

    let import = {
        let db = db.clone();
        let (p, u) = (p.clone(), u.clone());
        async move {
            for i in 0..60 {
                let worktree = db
                    .create_worktree(NewWorktree {
                        project_id: p.id.clone(),
                        path: format!("/ws/worktrees/p/{i}"),
                        branch: format!("perry/{i}"),
                        base_branch: "main".into(),
                        base_commit: None,
                    })
                    .await
                    .unwrap();
                let new = NewSession {
                    cwd: worktree.path.clone(),
                    worktree_id: Some(worktree.id.clone()),
                    ..new_session(&p, &u)
                };
                db.create_imported_session(new, import_of(None, &format!("t{i}"), false))
                    .await
                    .unwrap();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), import)
        .await
        .expect("the import must finish");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for task in noise {
        assert!(task.await.unwrap() > 0, "the noise writer must have run");
    }
    let imported: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE imported_from IS NOT NULL")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(imported, 60);
}

/// `begin_write` takes the write lock at `BEGIN`, before any read. A second connection with
/// no busy timeout cannot start a write transaction at that time. A deferred transaction
/// would take no lock yet, so this test fails for it.
#[tokio::test]
async fn begin_write_takes_the_write_lock_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = file_db(&dir).await;
    let holder = db.begin_write().await.unwrap();

    use sqlx::ConnectOptions;
    let mut other = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.path().join("perry.db"))
        .busy_timeout(Duration::ZERO)
        .connect()
        .await
        .unwrap();
    let busy = sqlx::query("BEGIN IMMEDIATE").execute(&mut other).await;
    assert!(busy.is_err(), "the lock must be held after begin_write");
    holder.commit().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut other)
        .await
        .unwrap();
    sqlx::query("ROLLBACK").execute(&mut other).await.unwrap();
}
