//! Tests of the import bundle format `perry-import-v1` (WI-128): the fixtures, the validator,
//! and the agreement of the JSON Schema with the Rust types.
//!
//! Set `PERRY_UPDATE_FIXTURES=1` to write the fixture files again.

mod builder;

use builder::{Expect, fixtures};
use perry_protocol::import::{ImportLimits, Manifest, parse_manifest, validate_manifest};
use perry_server::import::validate_bundle;
use serde_json::{Value, json};
use std::path::PathBuf;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import")
}

fn schema() -> jsonschema::Validator {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/import-format.schema.json");
    let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    jsonschema::validator_for(&value).expect("the schema is valid")
}

/// Limits for the fixture with the long line.
fn limits_for(name: &str) -> ImportLimits {
    match name {
        "bad-long-line" => ImportLimits {
            max_line_bytes: 1024,
            ..ImportLimits::default()
        },
        _ => ImportLimits::default(),
    }
}

fn first_manifest(tar_bytes: &[u8]) -> Option<Value> {
    let mut a = tar::Archive::new(tar_bytes);
    let mut e = a.entries().ok()?.next()?.ok()?;
    if e.path().ok()?.to_str()? != "manifest.json" {
        return None;
    }
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut e, &mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn code_name(c: perry_protocol::import::ImportIssueCode) -> String {
    serde_json::to_value(c)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn fixture_files_are_current() {
    let dir = fixture_dir();
    let update = std::env::var_os("PERRY_UPDATE_FIXTURES").is_some();
    let mut names = Vec::new();
    for f in fixtures() {
        let path = dir.join(format!("{}.tar", f.name));
        if update {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &f.tar).unwrap();
        } else {
            let on_disk = std::fs::read(&path).unwrap_or_else(|_| {
                panic!(
                    "{} is missing; run with PERRY_UPDATE_FIXTURES=1",
                    path.display()
                )
            });
            assert!(
                on_disk == f.tar,
                "{} is not current; run with PERRY_UPDATE_FIXTURES=1",
                path.display()
            );
        }
        names.push(format!("{}.tar", f.name));
    }
    // No old file stays.
    for e in std::fs::read_dir(&dir).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        if name.ends_with(".tar") && !names.contains(&name) {
            if update {
                std::fs::remove_file(dir.join(&name)).unwrap();
            } else {
                panic!("{name} is not made by the builder any more");
            }
        }
    }
}

#[test]
fn the_validator_gives_the_expected_result_for_each_fixture() {
    let schema = schema();
    for f in fixtures() {
        // Read the committed file, so that a stale file fails here too.
        let bytes =
            std::fs::read(fixture_dir().join(format!("{}.tar", f.name))).unwrap_or(f.tar.clone());
        let result = validate_bundle(bytes.as_slice(), &limits_for(f.name));
        match (&f.expect, result) {
            (Expect::Valid(warnings), Ok(report)) => {
                assert_eq!(
                    report.warnings.len(),
                    *warnings,
                    "{}: warnings {:?}",
                    f.name,
                    report.warnings
                );
                let manifest = first_manifest(&bytes).unwrap();
                assert!(
                    schema.is_valid(&manifest),
                    "{}: the schema refuses the manifest",
                    f.name
                );
                // The Rust types give back the same JSON (no field is lost or added).
                let typed: Manifest =
                    parse_manifest(&serde_json::to_vec(&manifest).unwrap()).unwrap();
                assert_eq!(
                    serde_json::to_value(&typed).unwrap(),
                    manifest,
                    "{}",
                    f.name
                );
                assert_eq!(report.sessions.len(), report.manifest.threads.len());
                assert_eq!(
                    report.attachments.len() as u64,
                    report.manifest.counts.attachments
                );
            }
            (Expect::Error(code), Err(errors)) => {
                assert_eq!(code_name(errors[0].code), *code, "{}: {:?}", f.name, errors);
                assert!(!errors[0].message.is_empty() && !errors[0].location.is_empty());
            }
            (Expect::Valid(_), Err(e)) => panic!("{}: expected valid, got {e:?}", f.name),
            (Expect::Error(c), Ok(_)) => panic!("{}: expected {c}, got valid", f.name),
        }
    }
}

#[test]
fn a_report_names_the_sessions_in_manifest_order() {
    let bytes = std::fs::read(fixture_dir().join("valid-tree.tar")).unwrap();
    let report = validate_bundle(bytes.as_slice(), &ImportLimits::default()).unwrap();
    let keys: Vec<_> = report.sessions.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["root", "delegate", "side"]);
    assert!(
        report
            .sessions
            .iter()
            .all(|s| s.entry_count > 0 && s.last_entry_id.is_some())
    );
}

#[test]
fn the_default_limit_for_a_line_is_applied() {
    // A line of 8 MiB + 1 byte with the default limits.
    let mut s = builder::Session::new("sess-big", 0x1);
    s.session_info("Big");
    let mut lines = s.lines();
    lines.push(format!("{{\"pad\":\"{}\"}}", "x".repeat(8 * 1024 * 1024)));
    let b = builder::Bundle::new(vec![builder::thread("root", "root", "Big")])
        .file("sessions/root.jsonl", builder::join_lines(&lines));
    let err = validate_bundle(b.tar().as_slice(), &ImportLimits::default()).unwrap_err();
    assert_eq!(code_name(err[0].code), "line_too_large");
}

#[test]
fn the_limits_for_size_and_file_count_are_applied() {
    let tar = fixtures()
        .into_iter()
        .find(|f| f.name == "valid-attachments")
        .unwrap()
        .tar;
    let l = ImportLimits {
        max_bundle_bytes: 2048,
        ..ImportLimits::default()
    };
    assert_eq!(
        code_name(validate_bundle(tar.as_slice(), &l).unwrap_err()[0].code),
        "bundle_too_large"
    );
    let l = ImportLimits {
        max_files: 1,
        ..ImportLimits::default()
    };
    assert_eq!(
        code_name(validate_bundle(tar.as_slice(), &l).unwrap_err()[0].code),
        "too_many_files"
    );
    let l = ImportLimits {
        max_attachment_bytes: 3,
        ..ImportLimits::default()
    };
    assert_eq!(
        code_name(validate_bundle(tar.as_slice(), &l).unwrap_err()[0].code),
        "file_too_large"
    );
    assert_eq!(
        code_name(
            validate_bundle(&b"not a tar file at all"[..], &ImportLimits::default()).unwrap_err()
                [0]
            .code
        ),
        "invalid_tar"
    );
}

/// How the schema and the Rust rules must answer for a changed manifest.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Agree {
    /// Both accept.
    Both,
    /// Both refuse.
    Neither,
    /// The schema accepts. Only Rust sees the problem (a rule across fields).
    RustOnly,
}

#[test]
fn the_schema_and_the_rust_rules_agree_on_changed_manifests() {
    let schema = schema();
    let tar = fixtures()
        .into_iter()
        .find(|f| f.name == "valid-tree")
        .unwrap()
        .tar;
    let base = first_manifest(&tar).unwrap();

    type Edit = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Edit, Agree)> = vec![
        ("no change", Box::new(|_| {}), Agree::Both),
        (
            "format",
            Box::new(|m| m["format"] = json!("x")),
            Agree::Neither,
        ),
        (
            "harness",
            Box::new(|m| m["harness"] = json!("other")),
            Agree::Neither,
        ),
        (
            "session_format",
            Box::new(|m| m["session_format"] = json!("pi-session-v2")),
            Agree::Neither,
        ),
        (
            "extra top field",
            Box::new(|m| m["extra"] = json!(1)),
            Agree::Neither,
        ),
        (
            "no warnings field",
            Box::new(|m| {
                m.as_object_mut().unwrap().remove("warnings");
            }),
            Agree::Neither,
        ),
        (
            "warning empty",
            Box::new(|m| m["warnings"] = json!([""])),
            Agree::Neither,
        ),
        (
            "warning text",
            Box::new(|m| m["warnings"] = json!(["a note"])),
            Agree::Both,
        ),
        (
            "source app empty",
            Box::new(|m| m["source"]["app"] = json!("")),
            Agree::Neither,
        ),
        (
            "source extra",
            Box::new(|m| m["source"]["x"] = json!(1)),
            Agree::Neither,
        ),
        (
            "exported_at no zone",
            Box::new(|m| m["source"]["exported_at"] = json!("2026-12-01T12:00:00")),
            Agree::Neither,
        ),
        (
            "exported_at offset",
            Box::new(|m| m["source"]["exported_at"] = json!("2026-12-01T12:00:00.123+02:00")),
            Agree::Both,
        ),
        (
            "exported_at lower t",
            Box::new(|m| m["source"]["exported_at"] = json!("2026-12-01t12:00:00z")),
            Agree::Neither,
        ),
        (
            "exported_at day 32",
            Box::new(|m| m["source"]["exported_at"] = json!("2026-12-32T12:00:00Z")),
            Agree::Neither,
        ),
        (
            "no projects",
            Box::new(|m| {
                m["projects"] = json!([]);
                m["counts"]["projects"] = json!(0);
            }),
            Agree::Neither,
        ),
        (
            "project remote null",
            Box::new(|m| m["projects"][0]["git_remote"] = Value::Null),
            Agree::Both,
        ),
        (
            "project remote missing",
            Box::new(|m| {
                m["projects"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("git_remote");
            }),
            Agree::Neither,
        ),
        (
            "project key upper",
            Box::new(|m| m["projects"][0]["key"] = json!("Main")),
            Agree::Neither,
        ),
        (
            "project name null",
            Box::new(|m| m["projects"][0]["name"] = Value::Null),
            Agree::Neither,
        ),
        (
            "thread key long",
            Box::new(|m| m["threads"][0]["key"] = json!("a".repeat(65))),
            Agree::Neither,
        ),
        (
            "thread title empty",
            Box::new(|m| m["threads"][0]["title"] = json!("")),
            Agree::Neither,
        ),
        (
            "thread title long",
            Box::new(|m| m["threads"][0]["title"] = json!("t".repeat(1025))),
            Agree::Neither,
        ),
        (
            "thread title control",
            Box::new(|m| m["threads"][0]["title"] = json!("a\nb")),
            Agree::Neither,
        ),
        (
            "thread kind",
            Box::new(|m| m["threads"][0]["kind"] = json!("main")),
            Agree::Neither,
        ),
        (
            "thread archived null",
            Box::new(|m| m["threads"][0]["archived"] = Value::Null),
            Agree::Neither,
        ),
        (
            "thread branch null",
            Box::new(|m| m["threads"][0]["branch"] = Value::Null),
            Agree::Both,
        ),
        (
            "thread branch missing",
            Box::new(|m| {
                m["threads"][0].as_object_mut().unwrap().remove("branch");
            }),
            Agree::Neither,
        ),
        (
            "thread source_id missing",
            Box::new(|m| {
                m["threads"][0].as_object_mut().unwrap().remove("source_id");
            }),
            Agree::Neither,
        ),
        (
            "thread extra field",
            Box::new(|m| m["threads"][0]["extra"] = json!(true)),
            Agree::Neither,
        ),
        (
            "root with parent",
            Box::new(|m| m["threads"][0]["parent_key"] = json!("delegate")),
            Agree::Neither,
        ),
        (
            "delegate no parent",
            Box::new(|m| m["threads"][1]["parent_key"] = Value::Null),
            Agree::Neither,
        ),
        (
            "delegate no call id",
            Box::new(|m| m["threads"][1]["parent_tool_call_id"] = Value::Null),
            Agree::Neither,
        ),
        (
            "delegate with fork id",
            Box::new(|m| m["threads"][1]["fork_entry_id"] = json!("00000001")),
            Agree::Neither,
        ),
        (
            "side chat no fork id",
            Box::new(|m| m["threads"][2]["fork_entry_id"] = Value::Null),
            Agree::Neither,
        ),
        (
            "side chat with call id",
            Box::new(|m| m["threads"][2]["parent_tool_call_id"] = json!("x")),
            Agree::Neither,
        ),
        (
            "fork id syntax",
            Box::new(|m| m["threads"][2]["fork_entry_id"] = json!("XYZ")),
            Agree::Neither,
        ),
        (
            "file wrong",
            Box::new(|m| m["threads"][0]["file"] = json!("sessions/other.jsonl")),
            Agree::RustOnly,
        ),
        (
            "file outside",
            Box::new(|m| m["threads"][0]["file"] = json!("../root.jsonl")),
            Agree::Neither,
        ),
        (
            "file absolute",
            Box::new(|m| m["threads"][0]["file"] = json!("/sessions/root.jsonl")),
            Agree::Neither,
        ),
        (
            "created after updated",
            Box::new(|m| m["threads"][0]["created_at"] = json!("2026-11-02T00:00:00Z")),
            Agree::RustOnly,
        ),
        (
            "offsets order",
            Box::new(|m| {
                m["threads"][0]["created_at"] = json!("2026-11-01T10:00:00+02:00");
                m["threads"][0]["updated_at"] = json!("2026-11-01T08:30:00Z");
            }),
            Agree::Both,
        ),
        (
            "duplicate thread key",
            Box::new(|m| m["threads"][1]["key"] = json!("root")),
            Agree::RustOnly,
        ),
        (
            "unknown project",
            Box::new(|m| m["threads"][0]["project_key"] = json!("zzz")),
            Agree::RustOnly,
        ),
        (
            "unknown parent",
            Box::new(|m| m["threads"][1]["parent_key"] = json!("zzz")),
            Agree::RustOnly,
        ),
        (
            "delegate of a delegate",
            Box::new(|m| m["threads"][2]["parent_key"] = json!("delegate")),
            Agree::RustOnly,
        ),
        (
            "counts threads",
            Box::new(|m| m["counts"]["threads"] = json!(9)),
            Agree::RustOnly,
        ),
        (
            "counts negative",
            Box::new(|m| m["counts"]["attachments"] = json!(-1)),
            Agree::Neither,
        ),
        (
            "counts float",
            Box::new(|m| m["counts"]["projects"] = json!(1.5)),
            Agree::Neither,
        ),
    ];
    for (name, edit, agree) in cases {
        let mut m = base.clone();
        edit(&mut m);
        let schema_ok = schema.is_valid(&m);
        let rust_ok = match parse_manifest(&serde_json::to_vec(&m).unwrap()) {
            Ok(typed) => validate_manifest(&typed, &ImportLimits::default()).is_empty(),
            Err(_) => false,
        };
        let got = match (schema_ok, rust_ok) {
            (true, true) => Agree::Both,
            (false, false) => Agree::Neither,
            (true, false) => Agree::RustOnly,
            (false, true) => panic!("{name}: the schema refuses a manifest that Rust accepts"),
        };
        assert_eq!(got, agree, "{name}: schema {schema_ok}, rust {rust_ok}");
    }
}

#[test]
fn the_spec_lists_each_error_code_and_each_fixture_code_is_in_it() {
    let doc = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/import-format.md"),
    )
    .unwrap();
    let table: Vec<&str> = doc
        .lines()
        .skip_while(|l| !l.starts_with("| Code |"))
        .skip(2)
        .take_while(|l| l.starts_with('|'))
        .collect();
    let codes: Vec<String> = table
        .iter()
        .map(|l| l.split('`').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 35, "the table of codes changed");
    for c in &codes {
        let parsed: Result<perry_protocol::import::ImportIssueCode, _> =
            serde_json::from_value(json!(c));
        assert!(
            parsed.is_ok_and(|p| !p.is_warning()),
            "{c} is not an error code"
        );
    }
    for f in fixtures() {
        if let Expect::Error(code) = f.expect {
            assert!(codes.iter().any(|c| c == code), "{code} is not in the spec");
        }
    }
}

#[test]
fn trailing_data_after_the_tar_end_counts_for_the_size_limit() {
    let mut tar = fixtures()
        .into_iter()
        .find(|f| f.name == "valid-root")
        .unwrap()
        .tar;
    let limits = ImportLimits {
        max_bundle_bytes: tar.len() as u64 + 100,
        ..ImportLimits::default()
    };
    assert!(validate_bundle(tar.as_slice(), &limits).is_ok());
    tar.extend(std::iter::repeat_n(0u8, 200));
    assert_eq!(
        code_name(validate_bundle(tar.as_slice(), &limits).unwrap_err()[0].code),
        "bundle_too_large"
    );
}

#[test]
fn a_manifest_with_many_faults_gives_at_most_200_errors() {
    let base = first_manifest(
        &fixtures()
            .into_iter()
            .find(|f| f.name == "valid-root")
            .unwrap()
            .tar,
    )
    .unwrap();
    let mut m = base.clone();
    let t = base["threads"][0].clone();
    let threads: Vec<Value> = (0..300)
        .map(|i| {
            let mut t = t.clone();
            t["key"] = json!(format!("t{i}"));
            t["file"] = json!(format!("sessions/t{i}.jsonl"));
            t["created_at"] = json!("bad");
            t
        })
        .collect();
    m["counts"]["threads"] = json!(300);
    m["threads"] = json!(threads);
    let b = builder::Bundle {
        manifest: m,
        files: Vec::new(),
    };
    let errors = validate_bundle(b.tar().as_slice(), &ImportLimits::default()).unwrap_err();
    assert!(errors.len() <= 200, "{}", errors.len());
}
