//! The launchd plist must pass `plutil -lint`. This is an integration test, so that the
//! child process does not run next to the lock tests of the library.
#![cfg(target_os = "macos")]

use perry_executor::service::{ServiceKind, ServiceSpec, launchd_plist};

#[test]
fn plist_passes_plutil() {
    let spec = ServiceSpec {
        kind: ServiceKind::Launchd,
        name: "gg.perry.executor".into(),
        exe: "/Users/a b/.local/bin/perry-executor".into(),
        home: "/Users/a b/.config/perry-executor".into(),
        log: "/Users/a b/Library/Logs/gg.perry.executor.log".into(),
        path: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x.plist");
    std::fs::write(&file, launchd_plist(&spec)).unwrap();
    let out = std::process::Command::new("plutil")
        .arg("-lint")
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
