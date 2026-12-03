use perry_layers::{LayerError, LayerFiles, Secrets, build_plan};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn files(items: &[(&str, &str)]) -> LayerFiles {
    let mut f = LayerFiles::new();
    for (p, c) in items {
        f.insert(*p, c.as_bytes()).unwrap();
    }
    f
}

fn settings_of(root: &Path, global: &LayerFiles, ws: &LayerFiles) -> Value {
    let plan = build_plan(root, global, ws, &Secrets::default()).unwrap();
    serde_json::from_slice(plan.get(".agent/settings.json").unwrap()).unwrap()
}

#[test]
fn deep_merge_and_workspace_scalar_wins() {
    let g = files(&[(
        "settings.json",
        r#"{"theme":"dark","a":{"x":1,"y":{"p":1,"q":2}},"list":[1,2]}"#,
    )]);
    let w = files(&[(
        "settings.json",
        r#"{"theme":"light","a":{"y":{"q":3},"z":4},"list":[3]}"#,
    )]);
    let s = settings_of(Path::new("/ws"), &g, &w);
    assert_eq!(s["theme"], "light");
    assert_eq!(s["a"], json!({"x":1,"y":{"p":1,"q":3},"z":4}));
    // Arrays that are not resource arrays are replaced, not joined.
    assert_eq!(s["list"], json!([3]));
}

#[test]
fn extension_flags_merge_by_name_and_the_workspace_wins() {
    // WI-059: `perryExtensionFlags` is a map from the flag name to a value. The merge keeps the
    // global flags that the workspace does not name, and a workspace `false` wins over `true`.
    let g = files(&[(
        "settings.json",
        r#"{"perryExtensionFlags":{"plan":true,"label":"global","only-global":true}}"#,
    )]);
    let w = files(&[(
        "settings.json",
        r#"{"perryExtensionFlags":{"plan":false,"label":"ws"}}"#,
    )]);
    let s = settings_of(Path::new("/ws"), &g, &w);
    assert_eq!(
        s["perryExtensionFlags"],
        json!({"plan": false, "label": "ws", "only-global": true})
    );
    // The same key in one layer only comes through unchanged.
    let s = settings_of(Path::new("/ws"), &g, &LayerFiles::new());
    assert_eq!(s["perryExtensionFlags"]["plan"], true);
}

#[test]
fn trust_is_always_set_and_overrides_layers() {
    let w = files(&[("settings.json", r#"{"defaultProjectTrust":"never"}"#)]);
    let s = settings_of(Path::new("/ws"), &LayerFiles::new(), &w);
    assert_eq!(s["defaultProjectTrust"], "always");
    let s = settings_of(Path::new("/ws"), &LayerFiles::new(), &LayerFiles::new());
    assert_eq!(s, json!({"defaultProjectTrust":"always"}));
}

#[test]
fn resource_arrays_are_the_union_with_absolute_paths() {
    let g = files(&[(
        "settings.json",
        r#"{"skills":["my-skills","/opt/skills"],"extensions":["ext/a.ts"],
            "packages":["npm:foo","./local-pkg",{"source":"pkgs/b","extensions":["x"]}]}"#,
    )]);
    let w = files(&[(
        "settings.json",
        r#"{"skills":["./ws-skills","my-skills"],"packages":["npm:foo","git:github.com/a/b"]}"#,
    )]);
    let s = settings_of(Path::new("/ws"), &g, &w);
    assert_eq!(
        s["skills"],
        json!([
            "/ws/.config/global/my-skills",
            "/opt/skills",
            "/ws/.config/workspace/ws-skills",
            "/ws/.config/workspace/my-skills"
        ])
    );
    assert_eq!(s["extensions"], json!(["/ws/.config/global/ext/a.ts"]));
    assert_eq!(
        s["packages"],
        json!([
            "npm:foo",
            "/ws/.config/global/local-pkg",
            {"source":"/ws/.config/global/pkgs/b","extensions":["x"]},
            "git:github.com/a/b"
        ])
    );
}

#[test]
fn conventional_layer_dirs_are_added_when_they_have_files() {
    let g = files(&[("skills/a/SKILL.md", "x"), ("prompts/p.md", "y")]);
    let w = files(&[
        ("skills/b/SKILL.md", "z"),
        ("settings.json", r#"{"skills":["extra"]}"#),
    ]);
    let s = settings_of(Path::new("/ws"), &g, &w);
    assert_eq!(
        s["skills"],
        json!([
            "/ws/.config/global/skills",
            "/ws/.config/workspace/skills",
            "/ws/.config/workspace/extra"
        ])
    );
    assert_eq!(s["prompts"], json!(["/ws/.config/global/prompts"]));
    assert!(s.get("themes").is_none());
}

#[test]
fn pattern_and_special_entries_stay_unchanged() {
    let g = files(&[(
        "settings.json",
        r#"{"extensions":["~/ext","!skip/**","+force","-off","builtin:mcp","a/*.ts","https://x.y/z"]}"#,
    )]);
    let s = settings_of(Path::new("/ws"), &g, &LayerFiles::new());
    assert_eq!(
        s["extensions"],
        json!([
            "~/ext",
            "!skip/**",
            "+force",
            "-off",
            "builtin:mcp",
            "a/*.ts",
            "https://x.y/z"
        ])
    );
}

#[test]
fn bad_settings_are_errors() {
    let bad = |text: &str| {
        let g = files(&[("settings.json", text)]);
        build_plan(
            Path::new("/ws"),
            &g,
            &LayerFiles::new(),
            &Secrets::default(),
        )
        .unwrap_err()
    };
    assert!(matches!(
        bad("{oops"),
        LayerError::SettingsJson {
            layer: "global",
            ..
        }
    ));
    assert!(matches!(bad("[1]"), LayerError::SettingsShape { .. }));
    assert!(matches!(
        bad(r#"{"skills":"x"}"#),
        LayerError::SettingsShape { .. }
    ));
    assert!(matches!(
        bad(r#"{"skills":[1]}"#),
        LayerError::SettingsShape { .. }
    ));
    assert!(matches!(
        bad(r#"{"packages":[{"x":1}]}"#),
        LayerError::SettingsShape { .. }
    ));
    let err = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &files(&[("settings.json", "nope")]),
        &Secrets::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        LayerError::SettingsJson {
            layer: "workspace",
            ..
        }
    ));
}

#[test]
fn relative_root_is_an_error() {
    let e = build_plan(
        Path::new("ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &Secrets::default(),
    );
    assert!(matches!(e, Err(LayerError::RootNotAbsolute(_))));
}

#[test]
fn single_files_workspace_wins_else_global() {
    // `models.json` here is not JSON, so it is not merged: the workspace file wins as a whole.
    let g = files(&[
        ("models.json", "gm"),
        ("SYSTEM.md", "gs"),
        ("APPEND_SYSTEM.md", "ga"),
    ]);
    let w = files(&[("models.json", "wm")]);
    let p = build_plan(Path::new("/ws"), &g, &w, &Secrets::default()).unwrap();
    assert_eq!(p.get(".agent/models.json"), Some(&b"wm"[..]));
    assert_eq!(p.get(".agent/SYSTEM.md"), Some(&b"gs"[..]));
    assert_eq!(p.get(".agent/APPEND_SYSTEM.md"), Some(&b"ga"[..]));
    let p = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(p.get(".agent/models.json").is_none());
}

#[test]
fn models_json_joins_the_providers_of_both_layers() {
    let g = files(&[(
        "models.json",
        r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org/v1"},
                          "both": {"baseUrl": "http://g.example.org"}}}"#,
    )]);
    let w = files(&[(
        "models.json",
        r#"{"providers": {"both": {"baseUrl": "http://w.example.org"},
                          "mine": {"baseUrl": "http://mine.example.org"}}}"#,
    )]);
    let p = build_plan(Path::new("/ws"), &g, &w, &Secrets::default()).unwrap();
    let v: serde_json::Value =
        serde_json::from_slice(p.get(".agent/models.json").unwrap()).unwrap();
    let providers = v["providers"].as_object().unwrap();
    assert_eq!(providers.len(), 3);
    assert_eq!(providers["inst"]["baseUrl"], "http://llm.example.org/v1");
    assert_eq!(providers["both"]["baseUrl"], "http://w.example.org");
    assert_eq!(providers["mine"]["baseUrl"], "http://mine.example.org");
    // One layer only: the file is copied as it is.
    let text = r#"{ "providers": {} }"#;
    let p = build_plan(
        Path::new("/ws"),
        &files(&[("models.json", text)]),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert_eq!(p.get(".agent/models.json"), Some(text.as_bytes()));
}

#[test]
fn a_global_key_and_a_global_provider_reach_a_workspace_with_its_own_file() {
    let g = files(&[(
        "models.json",
        r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org/v1"}}}"#,
    )]);
    let w = files(&[("models.json", r#"{"providers": {"mine": {}}}"#)]);
    let mut secrets = Secrets::default();
    secrets.global.insert("inst".into(), "gk".into());
    let p = build_plan(Path::new("/ws"), &g, &w, &secrets).unwrap();
    let models: serde_json::Value =
        serde_json::from_slice(p.get(".agent/models.json").unwrap()).unwrap();
    assert!(models["providers"]["inst"].is_object());
    let auth: serde_json::Value =
        serde_json::from_slice(p.get(".agent/auth.json").unwrap()).unwrap();
    assert_eq!(auth["inst"]["key"], "gk");
}

#[test]
fn context_files_go_to_their_places() {
    let g = files(&[("AGENTS.md", "global ctx")]);
    let w = files(&[("AGENTS.md", "ws ctx")]);
    let p = build_plan(Path::new("/ws"), &g, &w, &Secrets::default()).unwrap();
    assert_eq!(p.get(".agent/AGENTS.md"), Some(&b"global ctx"[..]));
    assert_eq!(p.get("AGENTS.md"), Some(&b"ws ctx"[..]));
    assert_eq!(p.get(".config/global/AGENTS.md"), Some(&b"global ctx"[..]));
    assert_eq!(p.get(".config/workspace/AGENTS.md"), Some(&b"ws ctx"[..]));
}

#[test]
fn auth_json_workspace_secret_wins_and_is_private() {
    let mut secrets = Secrets::default();
    secrets.global.insert("anthropic".into(), "g-key".into());
    secrets.global.insert("openai".into(), "o-key".into());
    secrets.workspace.insert("anthropic".into(), "w-key".into());
    let p = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &secrets,
    )
    .unwrap();
    let auth: Value = serde_json::from_slice(p.get(".agent/auth.json").unwrap()).unwrap();
    assert_eq!(
        auth,
        json!({
            "anthropic": {"type":"api_key","key":"w-key"},
            "openai": {"type":"api_key","key":"o-key"}
        })
    );
    assert!(p.files()[".agent/auth.json"].private);
    secrets.workspace.insert(String::new(), "x".into());
    let e = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &secrets,
    );
    assert!(matches!(e, Err(LayerError::EmptySecretName)));
}

#[test]
fn layer_paths_are_validated() {
    let mut f = LayerFiles::new();
    for bad in [
        "", "/abs", "../x", "a/../b", "a//b", "./a", "a\\b", "a/", "a\0b",
    ] {
        assert!(
            matches!(f.insert(bad, ""), Err(LayerError::InvalidPath { .. })),
            "{bad:?}"
        );
    }
    f.insert("a/b", "x").unwrap();
    assert!(matches!(
        f.insert("a", "x"),
        Err(LayerError::PathConflict { .. })
    ));
    assert!(matches!(
        f.insert("a/b/c", "x"),
        Err(LayerError::PathConflict { .. })
    ));
    f.insert("a/b", "y").unwrap();
    assert_eq!(f.get("a/b"), Some(&b"y"[..]));
}

#[test]
fn layer_files_are_copied() {
    let g = files(&[("skills/s/SKILL.md", "s"), ("settings.json", "{}")]);
    let w = files(&[("prompts/p.md", "p")]);
    let p = build_plan(Path::new("/ws"), &g, &w, &Secrets::default()).unwrap();
    assert_eq!(p.get(".config/global/skills/s/SKILL.md"), Some(&b"s"[..]));
    assert_eq!(p.get(".config/global/settings.json"), Some(&b"{}"[..]));
    assert_eq!(p.get(".config/workspace/prompts/p.md"), Some(&b"p"[..]));
}

// ---- apply ----

fn apply(root: &Path, g: &LayerFiles, w: &LayerFiles) -> perry_layers::ApplyReport {
    build_plan(root, g, w, &Secrets::default())
        .unwrap()
        .apply()
        .unwrap()
}

#[test]
fn apply_writes_files_and_uses_root_in_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let g = files(&[("AGENTS.md", "g"), ("settings.json", r#"{"skills":["s"]}"#)]);
    let w = files(&[("AGENTS.md", "w")]);
    apply(root, &g, &w);
    assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "w");
    assert_eq!(
        fs::read_to_string(root.join(".agent/AGENTS.md")).unwrap(),
        "g"
    );
    assert_eq!(
        fs::read_to_string(root.join(".config/global/AGENTS.md")).unwrap(),
        "g"
    );
    let s: Value =
        serde_json::from_slice(&fs::read(root.join(".agent/settings.json")).unwrap()).unwrap();
    let want = root.join(".config/global/s");
    assert_eq!(s["skills"], json!([want.to_string_lossy()]));
    assert!(root.join(".config/.perry-layers.json").is_file());
    // No temporary files stay.
    assert!(!root.join(".agent/.settings.json.perry-tmp").exists());
}

#[cfg(unix)]
#[test]
fn auth_json_has_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    apply(dir.path(), &LayerFiles::new(), &LayerFiles::new());
    let mode = fs::metadata(dir.path().join(".agent/auth.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn apply_keeps_files_that_perry_does_not_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".agent")).unwrap();
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::write(root.join(".agent/trust.json"), "trust").unwrap();
    fs::write(root.join("sessions/s.jsonl"), "s").unwrap();
    fs::create_dir_all(root.join(".config/global")).unwrap();
    fs::write(root.join(".config/global/user-made.txt"), "u").unwrap();
    apply(root, &files(&[("AGENTS.md", "g")]), &LayerFiles::new());
    apply(root, &LayerFiles::new(), &LayerFiles::new());
    assert_eq!(
        fs::read_to_string(root.join(".agent/trust.json")).unwrap(),
        "trust"
    );
    assert_eq!(
        fs::read_to_string(root.join("sessions/s.jsonl")).unwrap(),
        "s"
    );
    assert_eq!(
        fs::read_to_string(root.join(".config/global/user-made.txt")).unwrap(),
        "u"
    );
}

#[test]
fn apply_removes_stale_owned_files_and_empty_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let g = files(&[("skills/a/SKILL.md", "a"), ("models.json", "{}")]);
    let w = files(&[("AGENTS.md", "w")]);
    apply(root, &g, &w);
    assert!(root.join("AGENTS.md").exists());
    assert!(root.join(".agent/models.json").exists());
    let report = apply(
        root,
        &files(&[("skills/b/SKILL.md", "b")]),
        &LayerFiles::new(),
    );
    assert!(!root.join("AGENTS.md").exists());
    assert!(!root.join(".agent/models.json").exists());
    assert!(!root.join(".config/global/skills/a").exists());
    assert!(root.join(".config/global/skills/b/SKILL.md").exists());
    assert!(root.join(".config/global").is_dir());
    assert!(report.removed.contains(&"AGENTS.md".to_owned()));
    // The root stays.
    assert!(root.is_dir());
}

#[test]
fn apply_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let g = files(&[("AGENTS.md", "g")]);
    let r1 = apply(dir.path(), &g, &LayerFiles::new());
    let r2 = apply(dir.path(), &g, &LayerFiles::new());
    assert_eq!(r1.written, r2.written);
    assert!(r2.removed.is_empty());
}

#[cfg(unix)]
#[test]
fn apply_rejects_symlinks_and_changes_nothing_outside() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".config")).unwrap();
    symlink(outside.path(), root.join(".config/global")).unwrap();
    let plan = build_plan(
        root,
        &files(&[("AGENTS.md", "g")]),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(matches!(
        plan.apply(),
        Err(LayerError::UnsafeDestination { .. })
    ));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);

    // A symlink at a file target is also rejected.
    fs::remove_file(root.join(".config/global")).unwrap();
    fs::create_dir_all(root.join(".agent")).unwrap();
    let victim = outside.path().join("victim");
    fs::write(&victim, "keep").unwrap();
    symlink(&victim, root.join(".agent/settings.json")).unwrap();
    let plan = build_plan(
        root,
        &LayerFiles::new(),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(matches!(
        plan.apply(),
        Err(LayerError::UnsafeDestination { .. })
    ));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn apply_rejects_a_directory_where_a_file_goes() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("AGENTS.md")).unwrap();
    let plan = build_plan(
        dir.path(),
        &LayerFiles::new(),
        &files(&[("AGENTS.md", "w")]),
        &Secrets::default(),
    )
    .unwrap();
    assert!(matches!(
        plan.apply(),
        Err(LayerError::UnsafeDestination { .. })
    ));
}

#[test]
fn bad_manifest_is_an_error_and_does_not_delete() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim");
    fs::write(&victim, "keep").unwrap();
    fs::create_dir_all(root.join(".config")).unwrap();
    let evil = format!(r#"{{"version":1,"files":["../{}/victim"]}}"#, "x");
    fs::write(root.join(".config/.perry-layers.json"), evil).unwrap();
    let plan = build_plan(
        root,
        &LayerFiles::new(),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(matches!(plan.apply(), Err(LayerError::Manifest { .. })));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    fs::write(root.join(".config/.perry-layers.json"), "not json").unwrap();
    assert!(matches!(plan.apply(), Err(LayerError::Manifest { .. })));
}

#[test]
fn failed_apply_can_be_repeated() {
    // A directory blocks the file `AGENTS.md`. The check fails before any write.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("AGENTS.md")).unwrap();
    let w = files(&[("AGENTS.md", "w")]);
    let plan = build_plan(root, &LayerFiles::new(), &w, &Secrets::default()).unwrap();
    assert!(plan.apply().is_err());
    assert!(!root.join(".agent/settings.json").exists());
    fs::remove_dir(root.join("AGENTS.md")).unwrap();
    plan.apply().unwrap();
    assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), "w");
}

#[test]
fn manifest_cannot_name_files_that_perry_does_not_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::create_dir_all(root.join(".agent")).unwrap();
    fs::create_dir_all(root.join(".config")).unwrap();
    fs::write(root.join("sessions/s.jsonl"), "s").unwrap();
    fs::write(root.join(".agent/trust.json"), "t").unwrap();
    for path in [
        "sessions/s.jsonl",
        ".agent/trust.json",
        ".config/other.json",
    ] {
        let m = format!(r#"{{"version":1,"files":["{path}"]}}"#);
        fs::write(root.join(".config/.perry-layers.json"), m).unwrap();
        let plan = build_plan(
            root,
            &LayerFiles::new(),
            &LayerFiles::new(),
            &Secrets::default(),
        )
        .unwrap();
        assert!(
            matches!(plan.apply(), Err(LayerError::Manifest { .. })),
            "{path}"
        );
    }
    assert!(root.join("sessions/s.jsonl").exists());
    assert!(root.join(".agent/trust.json").exists());
}

#[test]
fn file_and_directory_swap_between_applies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let none = LayerFiles::new();
    apply(root, &files(&[("skills/tool", "file")]), &none);
    apply(root, &files(&[("skills/tool/SKILL.md", "dir")]), &none);
    assert_eq!(
        fs::read_to_string(root.join(".config/global/skills/tool/SKILL.md")).unwrap(),
        "dir"
    );
    apply(root, &files(&[("skills/tool", "file")]), &none);
    assert_eq!(
        fs::read_to_string(root.join(".config/global/skills/tool")).unwrap(),
        "file"
    );
}

#[cfg(unix)]
#[test]
fn planted_temp_symlink_is_not_followed() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    let victim = outside.path().join("victim");
    fs::write(&victim, "keep").unwrap();
    fs::create_dir_all(root.join(".agent")).unwrap();
    symlink(&victim, root.join(".agent/.auth.json.perry-tmp")).unwrap();
    let mut secrets = Secrets::default();
    secrets.global.insert("anthropic".into(), "secret".into());
    build_plan(root, &LayerFiles::new(), &LayerFiles::new(), &secrets)
        .unwrap()
        .apply()
        .unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    assert!(
        fs::read_to_string(root.join(".agent/auth.json"))
            .unwrap()
            .contains("secret")
    );
}

#[test]
fn stage_failure_keeps_old_files() {
    // A directory blocks the temporary path of a later file. Staging fails.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let none = LayerFiles::new();
    apply(root, &files(&[("AGENTS.md", "old")]), &none);
    fs::create_dir_all(root.join(".agent/.settings.json.perry-tmp")).unwrap();
    let plan = build_plan(
        root,
        &files(&[("AGENTS.md", "new")]),
        &none,
        &Secrets::default(),
    )
    .unwrap();
    assert!(plan.apply().is_err());
    assert_eq!(
        fs::read_to_string(root.join(".agent/AGENTS.md")).unwrap(),
        "old"
    );
    assert!(!root.join(".agent/.AGENTS.md.perry-tmp").exists());
}

#[test]
fn auth_json_keeps_preserved_entries_and_secrets_replace_them() {
    let mut secrets = Secrets::default();
    secrets.preserved.insert(
        "github-copilot".into(),
        json!({"type":"oauth","refresh":"r","access":"a","expires":1}),
    );
    secrets
        .preserved
        .insert("openai".into(), json!({"type":"oauth","refresh":"x"}));
    secrets.workspace.insert("openai".into(), "o-key".into());
    let p = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &secrets,
    )
    .unwrap();
    let auth: Value = serde_json::from_slice(p.get(".agent/auth.json").unwrap()).unwrap();
    assert_eq!(
        auth,
        json!({
            "github-copilot": {"type":"oauth","refresh":"r","access":"a","expires":1},
            "openai": {"type":"api_key","key":"o-key"}
        })
    );
}

fn mcp_of(g: &LayerFiles, w: &LayerFiles) -> Option<Value> {
    let plan = build_plan(Path::new("/ws"), g, w, &Secrets::default()).unwrap();
    plan.get(".agent/mcp.json")
        .map(|b| serde_json::from_slice(b).unwrap())
}

#[test]
fn mcp_json_is_absent_when_no_layer_has_it() {
    assert!(mcp_of(&LayerFiles::new(), &LayerFiles::new()).is_none());
}

#[test]
fn mcp_servers_join_by_name_and_workspace_wins() {
    let g = files(&[(
        "mcp.json",
        r#"{"mcpServers": {"a": {"command": "ga"}, "b": {"command": "gb"}}, "x": 1}"#,
    )]);
    let w = files(&[(
        "mcp.json",
        r#"{"mcpServers": {"b": {"url": "https://w/b"}, "c": {"command": "wc"}}, "x": 2}"#,
    )]);
    let merged = mcp_of(&g, &w).unwrap();
    assert_eq!(
        merged,
        json!({"mcpServers": {
            "a": {"command": "ga"},
            // The workspace entry replaces the whole global entry.
            "b": {"url": "https://w/b"},
            "c": {"command": "wc"}}, "x": 2})
    );
    // One layer alone.
    let only_g = mcp_of(&g, &LayerFiles::new()).unwrap();
    assert_eq!(only_g["mcpServers"]["b"], json!({"command": "gb"}));
    let only_w = mcp_of(&LayerFiles::new(), &w).unwrap();
    assert_eq!(only_w["mcpServers"].as_object().unwrap().len(), 2);
}

#[test]
fn mcp_json_layers_are_copied_too() {
    let g = files(&[("mcp.json", r#"{"mcpServers": {}}"#)]);
    let plan = build_plan(
        Path::new("/ws"),
        &g,
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(plan.get(".config/global/mcp.json").is_some());
    let merged = plan.get(".agent/mcp.json").unwrap();
    assert!(merged.ends_with(b"\n"));
}

#[test]
fn bad_mcp_json_is_an_error() {
    let ok = LayerFiles::new();
    let bad = |c: &str| files(&[("mcp.json", c)]);
    for (content, expect) in [
        ("{", "invalid JSON"),
        ("[]", "must be an object"),
        (r#"{"mcpServers": []}"#, "`mcpServers` must be an object"),
    ] {
        let err = build_plan(Path::new("/ws"), &ok, &bad(content), &Secrets::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("workspace layer"), "{err}");
        assert!(err.contains(expect), "{err}");
    }
}

#[test]
fn mcp_json_is_owned_and_removed_when_stale() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    apply(
        root,
        &files(&[("mcp.json", r#"{"mcpServers": {"a": {}}}"#)]),
        &LayerFiles::new(),
    );
    assert!(root.join(".agent/mcp.json").exists());
    apply(root, &LayerFiles::new(), &LayerFiles::new());
    assert!(!root.join(".agent/mcp.json").exists());
}

#[test]
fn merged_settings_view_matches_the_plan() {
    let g = files(&[
        (
            "settings.json",
            r#"{"retry": {"enabled": true, "maxRetries": 5}, "skills": ["s"]}"#,
        ),
        ("skills/a/SKILL.md", ""),
    ]);
    let w = files(&[("settings.json", r#"{"retry": {"maxRetries": 1}}"#)]);
    let view = perry_layers::merged_settings_view(Path::new("/ws"), &g, &w).unwrap();
    assert_eq!(view, settings_of(Path::new("/ws"), &g, &w));
    assert_eq!(view["retry"], json!({"enabled": true, "maxRetries": 1}));
    assert_eq!(view["defaultProjectTrust"], "always");
    // The conventional directory of the global layer is in the list.
    assert_eq!(
        view["skills"],
        json!(["/ws/.config/global/skills", "/ws/.config/global/s"])
    );
}

#[test]
fn perry_providers_join_by_id_like_models_json() {
    let g = files(&[(
        "perry-providers.json",
        r#"{"providers": {"inst": {"baseUrl": "http://llm.example.org/v1"}, "both": {"baseUrl": "http://g.example.org"}}}"#,
    )]);
    let w = files(&[(
        "perry-providers.json",
        r#"{"providers": {"both": {"baseUrl": "http://w.example.org", "key": "none"}}}"#,
    )]);
    let plan = build_plan(Path::new("/ws"), &g, &w, &Secrets::default()).unwrap();
    let v: Value =
        serde_json::from_slice(plan.get(".agent/perry-providers.json").unwrap()).unwrap();
    assert_eq!(
        v["providers"]["inst"]["baseUrl"],
        "http://llm.example.org/v1"
    );
    assert_eq!(
        v["providers"]["both"],
        json!({"baseUrl": "http://w.example.org", "key": "none"})
    );
    // Both layer copies exist, and no models.json appears.
    assert!(plan.get(".config/global/perry-providers.json").is_some());
    assert!(plan.get(".agent/models.json").is_none());
    // No file in any layer: no generated file.
    let none = build_plan(
        Path::new("/ws"),
        &LayerFiles::new(),
        &LayerFiles::new(),
        &Secrets::default(),
    )
    .unwrap();
    assert!(none.get(".agent/perry-providers.json").is_none());
}
