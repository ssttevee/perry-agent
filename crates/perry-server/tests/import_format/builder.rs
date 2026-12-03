//! Builder of `perry-import-v1` bundles for the tests (WI-128). It makes the same bytes on each
//! run: fixed ids, fixed times and fixed tar headers. The committed files in
//! `tests/fixtures/import/` come from [`fixtures`]. A test checks that they are current.

use serde_json::{Value, json};

pub const EXPORTED_AT: &str = "2026-12-01T12:00:00Z";

/// A pi session file (version 3) under construction. Entry ids count up from `seed`.
#[derive(Clone)]
pub struct Session {
    header: Value,
    entries: Vec<Value>,
    next: u32,
    clock: u64,
}

impl Session {
    pub fn new(header_id: &str, seed: u32) -> Self {
        Self {
            header: json!({
                "type": "session", "version": 3, "id": header_id,
                "timestamp": "2026-11-01T10:00:00.000Z", "cwd": "/original/path"
            }),
            entries: Vec::new(),
            next: seed,
            clock: 1_793_527_200_000,
        }
    }

    fn push(&mut self, ty: &str, mut fields: Value) -> String {
        let id = format!("{:08x}", self.next);
        self.next += 1;
        self.clock += 1000;
        let parent = self
            .entries
            .last()
            .map(|e| e["id"].clone())
            .unwrap_or(Value::Null);
        let obj = fields.as_object_mut().unwrap();
        obj.insert("type".into(), json!(ty));
        obj.insert("id".into(), json!(id));
        obj.insert("parentId".into(), parent);
        obj.insert("timestamp".into(), json!(iso(self.clock)));
        self.entries.push(fields);
        id
    }

    fn message(&mut self, mut message: Value) -> String {
        message["timestamp"] = json!(self.clock + 1000);
        self.push("message", json!({ "message": message }))
    }

    pub fn session_info(&mut self, name: &str) -> String {
        self.push("session_info", json!({ "name": name }))
    }

    pub fn custom_message(&mut self, text: &str) -> String {
        self.push(
            "custom_message",
            json!({ "customType": "import-note", "content": text, "display": true }),
        )
    }

    pub fn user(&mut self, text: &str) -> String {
        self.message(json!({ "role": "user", "content": text }))
    }

    pub fn user_blocks(&mut self, blocks: Value) -> String {
        self.message(json!({ "role": "user", "content": blocks }))
    }

    pub fn assistant(&mut self, blocks: Value, stop: &str) -> String {
        self.message(json!({
            "role": "assistant", "content": blocks,
            "api": "import", "provider": "imported", "model": "example-model",
            "usage": usage(), "stopReason": stop
        }))
    }

    pub fn text(&mut self, text: &str) -> String {
        self.assistant(json!([{ "type": "text", "text": text }]), "stop")
    }

    pub fn call(&mut self, call_id: &str, name: &str, arguments: Value) -> String {
        self.assistant(
            json!([{ "type": "toolCall", "id": call_id, "name": name, "arguments": arguments }]),
            "toolUse",
        )
    }

    pub fn result(&mut self, call_id: &str, name: &str, text: &str) -> String {
        self.message(json!({
            "role": "toolResult", "toolCallId": call_id, "toolName": name,
            "content": [{ "type": "text", "text": text }], "isError": false
        }))
    }

    pub fn compaction(&mut self, first_kept: &str) -> String {
        self.push(
            "compaction",
            json!({ "summary": "Digest of the earlier history.", "firstKeptEntryId": first_kept, "tokensBefore": 1000 }),
        )
    }

    /// The lines of the file, without line ends.
    pub fn lines(&self) -> Vec<String> {
        std::iter::once(&self.header)
            .chain(self.entries.iter())
            .map(|v| serde_json::to_string(v).unwrap())
            .collect()
    }

    /// A child file: the header of the child and the lines of this file up to `through`.
    pub fn fork(&self, child_id: &str, through: &str, seed: u32) -> Session {
        let at = self
            .entries
            .iter()
            .position(|e| e["id"] == through)
            .expect("entry exists")
            + 1;
        let mut header = self.header.clone();
        header["id"] = json!(child_id);
        header["parentSession"] = json!(format!(
            "/original/path/{}.jsonl",
            self.header["id"].as_str().unwrap()
        ));
        Session {
            header,
            entries: self.entries[..at].to_vec(),
            next: seed,
            clock: self.clock,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        join_lines(&self.lines())
    }
}

pub fn join_lines(lines: &[String]) -> Vec<u8> {
    let mut out = lines.join("\n").into_bytes();
    out.push(b'\n');
    out
}

fn iso(ms: u64) -> String {
    // The clock starts at 2026-11-01T10:00:00Z and only the seconds part grows in the tests.
    let secs = ms / 1000 - 1_793_527_200;
    format!(
        "2026-11-01T10:{:02}:{:02}.000Z",
        (secs / 60) % 60,
        secs % 60
    )
}

fn usage() -> Value {
    json!({
        "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
    })
}

/// A tar entry that the builder writes.
pub struct File {
    pub path: String,
    pub data: Vec<u8>,
    pub kind: tar::EntryType,
}

/// A bundle under construction.
pub struct Bundle {
    pub manifest: Value,
    pub files: Vec<File>,
}

pub fn thread(key: &str, kind: &str, title: &str) -> Value {
    json!({
        "key": key, "project_key": "main", "title": title,
        "created_at": "2026-11-01T10:00:00Z", "updated_at": "2026-11-01T11:30:00+00:00",
        "kind": kind, "parent_key": null, "parent_tool_call_id": null, "fork_entry_id": null,
        "file": format!("sessions/{key}.jsonl"), "model_hint": "example-model",
        "archived": false, "branch": "feature/example", "source_id": format!("src-{key}")
    })
}

impl Bundle {
    pub fn new(threads: Vec<Value>) -> Self {
        let n = threads.len();
        Bundle {
            manifest: json!({
                "format": "perry-import-v1", "harness": "pi", "session_format": "pi-session-v3",
                "source": { "app": "example-app", "version": "1.2.3", "exported_at": EXPORTED_AT },
                "projects": [{
                    "key": "main", "name": "example", "git_remote": "https://git.example.org/team/example.git",
                    "default_branch": "main", "source_id": "project-1"
                }],
                "threads": threads, "warnings": [],
                "counts": { "projects": 1, "threads": n, "attachments": 0 }
            }),
            files: Vec::new(),
        }
    }

    pub fn file(mut self, path: &str, data: Vec<u8>) -> Self {
        self.files.push(File {
            path: path.into(),
            data,
            kind: tar::EntryType::Regular,
        });
        self
    }

    pub fn session(self, key: &str, s: &Session) -> Self {
        self.file(&format!("sessions/{key}.jsonl"), s.bytes())
    }

    pub fn attachment(mut self, key: &str, name: &str, data: &[u8]) -> Self {
        self.manifest["counts"]["attachments"] =
            json!(self.manifest["counts"]["attachments"].as_u64().unwrap() + 1);
        self.file(&format!("attachments/{key}/{name}"), data.to_vec())
    }

    /// Change the manifest.
    pub fn edit(mut self, f: impl FnOnce(&mut Value)) -> Self {
        f(&mut self.manifest);
        self
    }

    /// The tar bytes: the manifest first, then the files in order.
    pub fn tar(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let manifest = serde_json::to_vec_pretty(&self.manifest).unwrap();
        write_entry(
            &mut out,
            "manifest.json",
            &manifest,
            tar::EntryType::Regular,
        );
        for f in &self.files {
            write_entry(&mut out, &f.path, &f.data, f.kind);
        }
        out.extend(std::iter::repeat_n(0u8, 1024));
        out
    }

    /// The tar bytes with the files only (no manifest), for the missing manifest case.
    pub fn tar_without_manifest(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for f in &self.files {
            write_entry(&mut out, &f.path, &f.data, f.kind);
        }
        out.extend(std::iter::repeat_n(0u8, 1024));
        out
    }
}

/// Write one tar entry with fixed metadata. The path is written as it is (a test can use `..`).
fn write_entry(out: &mut Vec<u8>, path: &str, data: &[u8], kind: tar::EntryType) {
    let mut h = tar::Header::new_gnu();
    {
        let name = &mut h.as_old_mut().name;
        assert!(path.len() < 100, "test path too long for the plain header");
        name[..path.len()].copy_from_slice(path.as_bytes());
    }
    h.set_entry_type(kind);
    h.set_mode(0o644);
    h.set_uid(0);
    h.set_gid(0);
    h.set_mtime(0);
    h.set_size(if kind == tar::EntryType::Regular {
        data.len() as u64
    } else {
        0
    });
    h.set_cksum();
    out.extend_from_slice(h.as_bytes());
    if kind == tar::EntryType::Regular {
        out.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
    }
}

/// What a fixture must give.
pub enum Expect {
    /// The bundle is valid. The number is the number of warnings.
    Valid(usize),
    /// The first error has this code.
    Error(&'static str),
}

pub struct Fixture {
    pub name: &'static str,
    pub tar: Vec<u8>,
    pub expect: Expect,
}

fn root_session() -> Session {
    let mut s = Session::new("sess-root", 0x1000);
    s.session_info("Fix the build");
    s.custom_message(
        "This thread comes from another tool. Paths in old tool calls name another machine.",
    );
    let first = s.user("Please run the tests.");
    s.call("call-1", "bash", json!({ "command": "cargo test" }));
    s.result("call-1", "bash", "ok");
    s.compaction(&first);
    s.text("The tests pass.");
    s
}

/// A root with a delegate call and a result. Returns the session and the id of the call.
fn root_with_delegate() -> (Session, String) {
    let mut s = root_session();
    s.user("Ask a helper to check the docs.");
    s.call(
        "deleg-1",
        "delegate",
        json!({ "task": "Check the docs", "title": "Docs check" }),
    );
    s.result("deleg-1", "delegate", "The docs are fine.");
    let last = s.text("The helper says the docs are fine.");
    (s, last)
}

fn child_session(id: &str, title: &str, seed: u32) -> Session {
    let mut s = Session::new(id, seed);
    s.session_info(title);
    s.user("Check the docs");
    s.text("The docs are fine.");
    s
}

fn tree() -> Bundle {
    let (root, last) = root_with_delegate();
    let delegate = child_session("sess-delegate", "Docs check", 0x2000);
    let mut side = root.fork("sess-side", &last, 0x3000);
    side.session_info("Side chat about the docs");
    side.user("What did the helper check?");
    side.text("It checked the docs.");
    let mut side_thread = thread("side", "side_chat", "Side chat about the docs");
    side_thread["parent_key"] = json!("root");
    side_thread["fork_entry_id"] = json!(last);
    let mut delegate_thread = thread("delegate", "delegate", "Docs check");
    delegate_thread["parent_key"] = json!("root");
    delegate_thread["parent_tool_call_id"] = json!("deleg-1");
    Bundle::new(vec![
        thread("root", "root", "Fix the build"),
        delegate_thread,
        side_thread,
    ])
    .session("root", &root)
    .session("delegate", &delegate)
    .session("side", &side)
}

fn fork_bundle() -> Bundle {
    let (root, last) = root_with_delegate();
    let mut fork = root.fork("sess-fork", &last, 0x4000);
    fork.user("Try another way.");
    fork.text("I will try another way.");
    let mut t = thread("forked", "fork", "Fix the build (fork)");
    t["parent_key"] = json!("root");
    t["fork_entry_id"] = json!(last);
    Bundle::new(vec![thread("root", "root", "Fix the build"), t])
        .session("root", &root)
        .session("forked", &fork)
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==";

fn with_attachment() -> Bundle {
    let mut s = Session::new("sess-att", 0x5000);
    s.session_info("Look at the files");
    s.user_blocks(json!([
        { "type": "text", "text": "See the image and <perry-import://attachments/root/notes.txt> please." },
        { "type": "image", "data": PNG, "mimeType": "image/png" }
    ]));
    s.text("I see both.");
    Bundle::new(vec![thread("root", "root", "Look at the files")])
        .session("root", &s)
        .attachment("root", "notes.txt", b"example notes\n")
}

/// A root with an attachment, a fork of the root and a fork of that fork (WI-133). The copied
/// lines hold references to the attachments of the threads that wrote them. `root_ref` is the
/// text of the line of the root (a reference to an attachment of the root), `fork_ref` is the
/// text of the line that the first fork adds, and `deep_ref` is the line that the second fork
/// adds.
fn fork_chain(root_ref: &str, fork_ref: &str, deep_ref: &str) -> Bundle {
    let mut root = Session::new("sess-root", 0x1000);
    root.session_info("Look at the files");
    root.user(root_ref);
    let last = root.text("Seen.");
    let mut fork = root.fork("sess-fork", &last, 0x4000);
    fork.user(fork_ref);
    let fork_last = fork.text("Seen again.");
    let mut deep = fork.fork("sess-deep", &fork_last, 0x5000);
    deep.user(deep_ref);
    deep.text("Seen a third time.");
    let mut t = thread("forked", "fork", "Fork");
    t["parent_key"] = json!("root");
    t["fork_entry_id"] = json!(last);
    let mut d = thread("deep", "fork", "Fork of the fork");
    d["parent_key"] = json!("forked");
    d["fork_entry_id"] = json!(fork_last);
    Bundle::new(vec![thread("root", "root", "Look at the files"), t, d])
        .session("root", &root)
        .session("forked", &fork)
        .session("deep", &deep)
        .attachment("root", "notes.txt", b"example notes\n")
        .attachment("forked", "own.txt", b"own notes\n")
        .attachment("deep", "mine.txt", b"mine\n")
}

const ROOT_REF: &str = "See <perry-import://attachments/root/notes.txt> please.";
const FORK_REF: &str = "And <perry-import://attachments/forked/own.txt> too.";
const DEEP_REF: &str = "Also <perry-import://attachments/deep/mine.txt>.";

fn simple_root() -> Bundle {
    Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &root_session())
}

fn bad(name: &'static str, code: &'static str, b: Bundle) -> Fixture {
    Fixture {
        name,
        tar: b.tar(),
        expect: Expect::Error(code),
    }
}

/// All fixtures. The names are the file names (with `.tar`) in `tests/fixtures/import/`.
pub fn fixtures() -> Vec<Fixture> {
    let mut v = vec![
        Fixture {
            name: "valid-root",
            tar: simple_root().tar(),
            expect: Expect::Valid(0),
        },
        Fixture {
            name: "valid-tree",
            tar: tree().tar(),
            expect: Expect::Valid(0),
        },
        Fixture {
            name: "valid-fork",
            tar: fork_bundle().tar(),
            expect: Expect::Valid(0),
        },
        Fixture {
            name: "valid-fork-attachment-refs",
            tar: fork_chain(ROOT_REF, FORK_REF, DEEP_REF).tar(),
            expect: Expect::Valid(0),
        },
        Fixture {
            name: "valid-attachments",
            tar: with_attachment().tar(),
            expect: Expect::Valid(0),
        },
    ];

    // A call with no result is a warning.
    let mut s = Session::new("sess-open", 0x6000);
    s.session_info("Open call");
    s.user("Run it.");
    s.call("call-9", "bash", json!({ "command": "sleep 1" }));
    v.push(Fixture {
        name: "valid-unmatched-call",
        tar: Bundle::new(vec![thread("root", "root", "Open call")])
            .session("root", &s)
            .tar(),
        expect: Expect::Valid(1),
    });

    v.push(bad(
        "bad-path-traversal",
        "invalid_path",
        simple_root().file("sessions/../../etc/x.jsonl", b"{}\n".to_vec()),
    ));
    v.push(bad(
        "bad-absolute-path",
        "invalid_path",
        simple_root().file("/sessions/x.jsonl", b"{}\n".to_vec()),
    ));
    v.push(bad(
        "bad-unexpected-file",
        "unexpected_file",
        simple_root().file("notes/readme.txt", b"hello\n".to_vec()),
    ));
    v.push(bad("bad-symlink", "invalid_entry_type", {
        let mut b = simple_root();
        b.files.push(File {
            path: "attachments/root/link".into(),
            data: Vec::new(),
            kind: tar::EntryType::Symlink,
        });
        b
    }));
    v.push(bad(
        "bad-duplicate-path",
        "duplicate_path",
        simple_root().file("sessions/root.jsonl", root_session().bytes()),
    ));
    v.push(bad(
        "bad-unknown-harness",
        "unsupported_harness",
        simple_root().edit(|m| m["harness"] = json!("other")),
    ));
    v.push(bad(
        "bad-unknown-format",
        "unsupported_format",
        simple_root().edit(|m| m["format"] = json!("perry-import-v2")),
    ));
    v.push(bad(
        "bad-unknown-session-format",
        "unsupported_session_format",
        simple_root().edit(|m| m["session_format"] = json!("pi-session-v4")),
    ));
    v.push(bad("bad-missing-parent", "invalid_reference", {
        let mut b = tree();
        b.manifest["threads"][1]["parent_key"] = json!("nobody");
        b
    }));
    v.push(bad(
        "bad-child-before-parent",
        "invalid_order",
        tree().edit(|m| m["threads"].as_array_mut().unwrap().swap(0, 1)),
    ));
    v.push(bad(
        "bad-project-missing",
        "invalid_reference",
        simple_root().edit(|m| m["threads"][0]["project_key"] = json!("other")),
    ));
    v.push(bad(
        "bad-count",
        "count_mismatch",
        simple_root().edit(|m| m["counts"]["threads"] = json!(2)),
    ));
    v.push(bad(
        "bad-missing-session",
        "missing_session",
        Bundle::new(vec![thread("root", "root", "Fix the build")]),
    ));
    v.push(bad("bad-delegate-call", "invalid_tool_call", {
        let mut b = tree();
        b.manifest["threads"][1]["parent_tool_call_id"] = json!("missing-call");
        b
    }));
    v.push(bad("bad-fork-prefix", "invalid_fork", {
        let (root, last) = root_with_delegate();
        let mut fork = root.fork("sess-fork", &last, 0x4000);
        fork.entries[2]["message"]["content"] = json!("Changed text.");
        fork.text("Fork text.");
        let mut t = thread("forked", "fork", "Fork");
        t["parent_key"] = json!("root");
        t["fork_entry_id"] = json!(last);
        Bundle::new(vec![thread("root", "root", "Fix the build"), t])
            .session("root", &root)
            .session("forked", &fork)
    }));
    v.push(bad("bad-fork-entry-missing", "invalid_fork", {
        let (root, last) = root_with_delegate();
        let fork = root.fork("sess-fork", &last, 0x4000);
        let mut t = thread("forked", "fork", "Fork");
        t["parent_key"] = json!("root");
        t["fork_entry_id"] = json!("deadbeef");
        Bundle::new(vec![thread("root", "root", "Fix the build"), t])
            .session("root", &root)
            .session("forked", &fork)
    }));
    v.push(bad("bad-parent-chain", "invalid_parent_chain", {
        let mut s = root_session();
        s.entries[3]["parentId"] = json!("00000000");
        Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &s)
    }));
    v.push(bad("bad-duplicate-entry-id", "duplicate_entry_id", {
        let mut s = root_session();
        s.entries[3]["id"] = s.entries[2]["id"].clone();
        Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &s)
    }));
    v.push(bad("bad-header-cwd", "invalid_session_header", {
        let mut s = root_session();
        s.header["cwd"] = json!(7);
        Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &s)
    }));
    v.push(bad("bad-assistant-fields", "invalid_message", {
        let mut s = root_session();
        let a = s.entries.len() - 1;
        s.entries[a]["message"]
            .as_object_mut()
            .unwrap()
            .remove("usage");
        Bundle::new(vec![thread("root", "root", "Fix the build")]).session("root", &s)
    }));
    v.push(bad("bad-image", "invalid_image", {
        let mut s = Session::new("sess-img", 0x7000);
        s.session_info("Image");
        s.user_blocks(json!([{ "type": "image", "data": "not base64!", "mimeType": "image/png" }]));
        Bundle::new(vec![thread("root", "root", "Image")]).session("root", &s)
    }));
    v.push(bad("bad-attachment-ref", "invalid_attachment_ref", {
        let mut s = Session::new("sess-ref", 0x8000);
        s.session_info("Ref");
        s.user("See <perry-import://attachments/root/missing.txt>.");
        Bundle::new(vec![thread("root", "root", "Ref")]).session("root", &s)
    }));
    // The new line of a fork can only name the thread of the fork.
    v.push(bad(
        "bad-fork-new-line-names-parent",
        "invalid_attachment_ref",
        fork_chain(ROOT_REF, ROOT_REF, DEEP_REF),
    ));
    // The new line of a fork of a fork can only name its own thread.
    v.push(bad(
        "bad-fork-new-line-names-root",
        "invalid_attachment_ref",
        fork_chain(ROOT_REF, FORK_REF, ROOT_REF),
    ));
    // A copied line must name an attachment that the bundle has.
    v.push(bad(
        "bad-fork-copied-ref-missing-file",
        "invalid_attachment_ref",
        fork_chain(
            "See <perry-import://attachments/root/missing.txt>.",
            FORK_REF,
            DEEP_REF,
        ),
    ));
    // The parent line names the thread of the child: it is not valid in the parent.
    v.push(bad(
        "bad-fork-copied-ref-names-child",
        "invalid_attachment_ref",
        fork_chain(
            "See <perry-import://attachments/forked/own.txt>.",
            FORK_REF,
            DEEP_REF,
        ),
    ));
    v.push(bad("bad-no-title", "invalid_entry", {
        let mut s = Session::new("sess-title", 0x9000);
        s.user("Hello");
        Bundle::new(vec![thread("root", "root", "No title")]).session("root", &s)
    }));
    v.push(bad("bad-duplicate-session-id", "duplicate_session_id", {
        let (root, last) = root_with_delegate();
        let fork = root.fork("sess-root", &last, 0x4000);
        let mut t = thread("forked", "fork", "Fork");
        t["parent_key"] = json!("root");
        t["fork_entry_id"] = json!(last);
        Bundle::new(vec![thread("root", "root", "Fix the build"), t])
            .session("root", &root)
            .session("forked", &fork)
    }));
    // A line of 2 KiB. The test uses a limit of 1 KiB for it.
    v.push(bad("bad-long-line", "line_too_large", {
        let mut s = root_session();
        s.user(&"x".repeat(2048));
        Bundle::new(vec![thread("root", "root", "Long line")]).session("root", &s)
    }));
    v.push(bad("bad-duplicate-directory", "duplicate_path", {
        let mut b = simple_root();
        for _ in 0..2 {
            b.files.push(File {
                path: "sessions/".into(),
                data: Vec::new(),
                kind: tar::EntryType::Directory,
            });
        }
        b
    }));
    v.push(bad("bad-compaction-self", "invalid_entry", {
        let mut s = Session::new("sess-comp", 0xa000);
        s.session_info("Compaction");
        s.user("Hello");
        let next = format!("{:08x}", s.next);
        s.compaction(&next);
        Bundle::new(vec![thread("root", "root", "Compaction")]).session("root", &s)
    }));
    v.push(bad("bad-session-info-null", "invalid_entry", {
        let mut s = root_session();
        s.push("session_info", json!({ "name": null }));
        Bundle::new(vec![thread("root", "root", "Null name")]).session("root", &s)
    }));
    // A result that comes before its call gives two warnings (the result and the open call).
    v.push(Fixture {
        name: "valid-result-before-call",
        tar: {
            let mut s = Session::new("sess-order", 0xb000);
            s.session_info("Order");
            s.result("call-x", "bash", "early");
            s.call("call-x", "bash", json!({ "command": "true" }));
            Bundle::new(vec![thread("root", "root", "Order")])
                .session("root", &s)
                .tar()
        },
        expect: Expect::Valid(2),
    });
    v.push(Fixture {
        name: "bad-missing-manifest",
        tar: simple_root().tar_without_manifest(),
        expect: Expect::Error("missing_manifest"),
    });
    v
}
