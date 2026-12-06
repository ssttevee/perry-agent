//! The ssh-agents of the runner (WI-164). The tests use the real `ssh-agent`, `ssh-add` and
//! `ssh-keygen` programs and the real helper (`perry-runner ssh-askpass`). They need no
//! network, no ssh server and no key outside the test: each key is made in the test.
//!
//! A test is skipped, with a message, when one of the programs is missing.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perry_protocol::SecretScope;
use perry_protocol::SessionId;
use perry_protocol::runner::{ApiKey, RunnerSshKey};
use perry_runner::ssh::{AskFn, ProcKind, SshAgents, UnlockError};

const PASS: &str = "correct horse battery staple 7731";
const WRONG: &str = "not the passphrase 0042";

/// A command for a tool of ssh. It does not inherit the SSH variables of the session that runs
/// the tests (a forced `SSH_ASKPASS`, an agent socket, the variables of Perry).
fn tool(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", std::env::var("HOME").unwrap_or_default());
    cmd
}

fn have(program: &str) -> bool {
    tool(program)
        .arg("-?")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

/// Skip the test when a program is missing.
macro_rules! need_ssh {
    () => {
        if !(have("ssh-agent") && have("ssh-add") && have("ssh-keygen")) {
            eprintln!("SKIPPED: ssh-agent, ssh-add and ssh-keygen are needed for this test");
            return;
        }
    };
}

struct Made {
    key: RunnerSshKey,
    /// The private key text, to look for it in files.
    private: String,
}

/// Make a key with `ssh-keygen`, in a folder that the test removes.
fn make_key(dir: &Path, name: &str, passphrase: Option<&str>) -> Made {
    let file = dir.join(format!("k-{name}"));
    let status = tool("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-C",
            "",
            "-N",
            passphrase.unwrap_or(""),
            "-f",
        ])
        .arg(&file)
        .status()
        .expect("ssh-keygen runs");
    assert!(status.success());
    let private = std::fs::read_to_string(&file).unwrap();
    let public = std::fs::read_to_string(file.with_extension("pub"))
        .or_else(|_| std::fs::read_to_string(format!("{}.pub", file.display())))
        .unwrap();
    let list = tool("ssh-keygen")
        .arg("-lf")
        .arg(format!("{}.pub", file.display()))
        .output()
        .unwrap();
    let fingerprint = String::from_utf8_lossy(&list.stdout)
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    Made {
        key: RunnerSshKey {
            id: format!("id-{name}"),
            scope: SecretScope::Workspace,
            name: name.to_owned(),
            public_key: public.trim().to_owned(),
            fingerprint,
            has_passphrase: passphrase.is_some(),
            private_key: ApiKey(private.clone()),
        },
        private,
    }
}

type Calls = Arc<Mutex<Vec<(SessionId, String, bool)>>>;

/// An asker that answers from a list, in order, and records each call.
fn asker(answers: Vec<Result<String, UnlockError>>) -> (AskFn, Calls) {
    let calls: Calls = Arc::default();
    let queue = Arc::new(Mutex::new(
        answers
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
    ));
    let seen = calls.clone();
    let ask: AskFn = Arc::new(move |session, key, retry| {
        seen.lock().unwrap().push((session, key, retry));
        let next = queue.lock().unwrap().pop_front();
        Box::pin(async move {
            next.unwrap_or_else(|| Err(UnlockError::Failed("no answer is left".to_owned())))
        })
    });
    (ask, calls)
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    agents: SshAgents,
}

fn fixture() -> Fixture {
    // A short path: the path of a socket has a small limit on macOS.
    let dir = tempfile::Builder::new()
        .prefix("psh")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path().join("r");
    let agents = SshAgents::new(root.clone(), "ssh-agent".into(), "ssh-add".into());
    agents
        .set_helper_program(Path::new(env!("CARGO_BIN_EXE_perry-runner")))
        .unwrap();
    Fixture {
        _dir: dir,
        root,
        agents,
    }
}

fn run_in_env<S: AsRef<std::ffi::OsStr>>(
    agents: &SshAgents,
    session: SessionId,
    program: &str,
    args: &[S],
) -> Output {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .stdin(Stdio::null());
    for (name, value) in agents.env_for(Some(session), ProcKind::Pi) {
        cmd.env(name, value);
    }
    cmd.output().unwrap()
}

/// The fingerprints that an agent holds (`ssh-add -l`).
/// The arguments of the command that makes ssh ask the helper for the passphrase of a slot file.
/// `ssh-add` always names the key file in its prompt. `ssh-keygen -y` does not in OpenSSH 9.2.
fn unlock_args(slot: &Path, ttl: &str) -> Vec<String> {
    vec!["-t".to_owned(), ttl.to_owned(), slot.display().to_string()]
}

fn loaded(agents: &SshAgents, session: Option<SessionId>) -> Vec<String> {
    let env = agents.env_for(session, ProcKind::Terminal);
    let Some(sock) = env.get("SSH_AUTH_SOCK") else {
        return Vec::new();
    };
    let out = tool("ssh-add")
        .arg("-l")
        .env("SSH_AUTH_SOCK", sock)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().find(|t| t.starts_with("SHA256:")))
        .map(str::to_owned)
        .collect()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(files_under(&path));
            } else {
                out.push(path);
            }
        }
    }
    out
}

/// The slot file of a key that has a passphrase, in the dir of the agent of `session`.
fn slot0(agents: &SshAgents, session: SessionId) -> PathBuf {
    let env = agents.env_for(Some(session), ProcKind::Pi);
    PathBuf::from(&env["PERRY_SSH_DIR"]).join("slot0")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_without_a_passphrase_goes_into_the_workspace_agent_and_never_a_file() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "plain", None);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(loaded(&f.agents, None), vec![k.key.fingerprint.clone()]);
    // A session without an agent of its own uses the workspace agent.
    let session = SessionId::new();
    assert_eq!(
        f.agents.env_for(Some(session), ProcKind::Pi)["SSH_AUTH_SOCK"],
        f.agents.env_for(None, ProcKind::Pi)["SSH_AUTH_SOCK"]
    );
    // No file of the runner holds the private key.
    let body = k.private.lines().nth(1).unwrap().to_owned();
    for file in files_under(&f.root) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        assert!(!text.contains(&body), "{} holds the key", file.display());
    }
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_with_a_passphrase_is_a_private_slot_file_and_is_not_loaded() {
    need_ssh!();
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    assert!(
        loaded(&f.agents, None).is_empty(),
        "a locked key is not loaded"
    );
    let env = f.agents.env_for(None, ProcKind::Pi);
    let dir = PathBuf::from(&env["PERRY_SSH_DIR"]);
    let slot = dir.join("slot0");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&slot), 0o600);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&f.root), 0o700);
    // The file is the encrypted key, and the passphrase is nowhere.
    let text = std::fs::read_to_string(&slot).unwrap();
    assert!(text.contains("BEGIN OPENSSH PRIVATE KEY"));
    for file in files_under(&f.root) {
        if let Ok(text) = std::fs::read_to_string(&file) {
            assert!(!text.contains(PASS));
        }
    }
    assert_eq!(env["SSH_ASKPASS_REQUIRE"], "force");
    // A terminal asks on its own terminal.
    assert!(
        !f.agents
            .env_for(None, ProcKind::Terminal)
            .contains_key("SSH_ASKPASS_REQUIRE")
    );
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_unlocks_a_locked_key_through_the_helper_and_the_agent_keeps_it() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, calls) = asker(vec![Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    // `ssh-add` reads the key file and asks for the passphrase as ssh does. It names the file
    // in the prompt on each OpenSSH version (`ssh-keygen -y` does not on version 9.2).
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(PASS));
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, session);
    assert_eq!(calls[0].1, k.key.id);
    assert!(!calls[0].2, "the first try is not a retry");
    // The key is in the agent now.
    assert_eq!(loaded(&f.agents, None), vec![k.key.fingerprint.clone()]);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_passphrase_gets_one_more_try() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, calls) = asker(vec![Ok(WRONG.to_owned()), Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let retries: Vec<bool> = calls.lock().unwrap().iter().map(|c| c.2).collect();
    assert_eq!(retries, vec![false, true]);
    assert_eq!(loaded(&f.agents, None).len(), 1);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_wrong_passphrases_fail_and_the_key_stays_locked() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, calls) = asker(vec![
        Ok(WRONG.to_owned()),
        Ok(WRONG.to_owned()),
        Ok(PASS.to_owned()),
    ]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains(WRONG) && !stderr.contains(PASS));
    assert!(loaded(&f.agents, None).is_empty());
    // Two tries for the first call of ssh. The third answer is for a later call.
    assert!(calls.lock().unwrap().len() >= 2);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_dialog_fails_the_ssh_command_with_a_clear_text() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, _calls) = asker(vec![Err(UnlockError::Denied(
        "the user cancelled the dialog".to_owned(),
    ))]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("the user cancelled the dialog"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(loaded(&f.agents, None).is_empty());
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_timeout_of_the_dialog_fails_the_ssh_command() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, _calls) = asker(vec![Err(UnlockError::Timeout(
        "the user did not answer in time".to_owned(),
    ))]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("did not answer in time"));
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unlocked_key_leaves_the_agent_after_the_ttl() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, calls) = asker(vec![Ok(PASS.to_owned()), Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(2))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let args = unlock_args(&slot, "2");
    assert!(
        run_in_env(&f.agents, session, "ssh-add", &args)
            .status
            .success()
    );
    assert_eq!(loaded(&f.agents, None).len(), 1);
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert!(loaded(&f.agents, None).is_empty(), "the TTL ended");
    // The next use needs a new unlock.
    assert!(
        run_in_env(&f.agents, session, "ssh-add", &args)
            .status
            .success()
    );
    assert_eq!(calls.lock().unwrap().len(), 2);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_helper_refuses_other_prompts_and_does_not_ask_the_server() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, calls) = asker(vec![Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let helper = f.agents.helper().display().to_string();
    for prompt in [
        "user@example.org's password: ",
        "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
        "Enter passphrase for /home/user/.ssh/id_ed25519: ",
    ] {
        let out = run_in_env(&f.agents, session, &helper, &[prompt]);
        assert!(!out.status.success(), "{prompt}");
        assert!(out.stdout.is_empty(), "{prompt}");
    }
    assert!(calls.lock().unwrap().is_empty());
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_private_session_agent_has_the_user_keys_and_a_shared_session_does_not() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let ws_key = make_key(keys.path(), "ws", None);
    let user_key = make_key(keys.path(), "mine", None);
    f.agents
        .set_workspace_keys(vec![ws_key.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let private = SessionId::new();
    let shared = SessionId::new();
    f.agents
        .set_session_keys(private, vec![user_key.key.clone()])
        .await
        .unwrap();
    let mut private_keys = loaded(&f.agents, Some(private));
    private_keys.sort();
    let mut expected = vec![
        ws_key.key.fingerprint.clone(),
        user_key.key.fingerprint.clone(),
    ];
    expected.sort();
    assert_eq!(private_keys, expected);
    // A shared session, a session without keys and a process without a session: the workspace
    // agent only.
    for session in [Some(shared), None] {
        assert_eq!(
            loaded(&f.agents, session),
            vec![ws_key.key.fingerprint.clone()]
        );
    }
    assert_ne!(
        f.agents.env_for(Some(private), ProcKind::Pi)["SSH_AUTH_SOCK"],
        f.agents.env_for(Some(shared), ProcKind::Pi)["SSH_AUTH_SOCK"]
    );
    // The key files and the sockets are different.
    assert_eq!(f.agents.agent_dirs().await.len(), 2);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_cannot_unlock_a_key_of_another_session_agent() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let user_key = make_key(keys.path(), "mine", Some(PASS));
    let (ask, calls) = asker(vec![Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    let owner = SessionId::new();
    let other = SessionId::new();
    f.agents
        .set_session_keys(owner, vec![user_key.key.clone()])
        .await
        .unwrap();
    let slot = slot0(&f.agents, owner);
    // The helper of the other session names the agent of the owner.
    let mut cmd = Command::new(f.agents.helper());
    cmd.arg(format!("Enter passphrase for {}: ", slot.display()))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("PERRY_SSH_SOCKET", f.agents.socket())
        .env("PERRY_SSH_DIR", slot.parent().unwrap())
        .env("PERRY_SSH_SESSION", other.to_string());
    let out = cmd.output().unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(calls.lock().unwrap().is_empty());
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_push_with_the_same_keys_keeps_an_unlock() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let locked = make_key(keys.path(), "locked", Some(PASS));
    let plain = make_key(keys.path(), "plain", None);
    let (ask, _calls) = asker(vec![Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    let ttl = Duration::from_secs(3600);
    f.agents
        .set_workspace_keys(vec![locked.key.clone()], ttl)
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    assert!(
        run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"))
            .status
            .success()
    );
    assert_eq!(loaded(&f.agents, None).len(), 1);
    // The same key and a new key: the unlock stays.
    f.agents
        .set_workspace_keys(vec![locked.key.clone(), plain.key.clone()], ttl)
        .await
        .unwrap();
    assert_eq!(loaded(&f.agents, None).len(), 2);
    // A key that leaves the list leaves the agent, also an unlocked one.
    f.agents
        .set_workspace_keys(vec![plain.key.clone()], ttl)
        .await
        .unwrap();
    assert_eq!(loaded(&f.agents, None), vec![plain.key.fingerprint.clone()]);
    assert!(!slot.exists(), "the slot file of a removed key is gone");
    // No key: no agent, no environment.
    f.agents.set_workspace_keys(Vec::new(), ttl).await.unwrap();
    assert!(f.agents.env_for(None, ProcKind::Pi).is_empty());
    assert!(f.agents.agent_dirs().await.is_empty());
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_list_removes_the_agent_of_a_session_and_its_files() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let user_key = make_key(keys.path(), "mine", Some(PASS));
    let ws_key = make_key(keys.path(), "ws", None);
    f.agents
        .set_workspace_keys(vec![ws_key.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    f.agents
        .set_session_keys(session, vec![user_key.key.clone()])
        .await
        .unwrap();
    let env = f.agents.env_for(Some(session), ProcKind::Pi);
    let dir = PathBuf::from(&env["PERRY_SSH_DIR"]);
    let sock = PathBuf::from(&env["SSH_AUTH_SOCK"]);
    assert!(dir.join("slot0").exists());
    f.agents
        .set_session_keys(session, Vec::new())
        .await
        .unwrap();
    assert!(!dir.exists(), "the directory of the agent is gone");
    assert!(std::os::unix::net::UnixStream::connect(&sock).is_err());
    // The next process of the session gets the workspace agent.
    assert_eq!(
        f.agents.env_for(Some(session), ProcKind::Pi)["SSH_AUTH_SOCK"],
        f.agents.env_for(None, ProcKind::Pi)["SSH_AUTH_SOCK"]
    );
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_that_an_earlier_run_left_are_removed_at_the_start() {
    need_ssh!();
    let dir = tempfile::Builder::new()
        .prefix("psh")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path().join("r");
    std::fs::create_dir_all(root.join("a-old")).unwrap();
    std::fs::write(root.join("a-old").join("slot0"), "old").unwrap();
    let _agents = SshAgents::new(root.clone(), "ssh-agent".into(), "ssh-add".into());
    assert!(!root.join("a-old").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_secret_reaches_the_log() {
    need_ssh!();
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Sink {
        type Writer = Sink;
        fn make_writer(&'a self) -> Sink {
            self.clone()
        }
    }
    let sink = Sink::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(sink.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let k = make_key(keys.path(), "locked", Some(PASS));
    let (ask, _calls) = asker(vec![Ok(WRONG.to_owned()), Ok(PASS.to_owned())]);
    f.agents.set_asker(ask);
    f.agents
        .set_workspace_keys(vec![k.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(out.status.success());
    f.agents.shutdown().await;
    let log = String::from_utf8_lossy(&sink.0.lock().unwrap()).to_string();
    let body = k.private.lines().nth(1).unwrap().to_owned();
    for secret in [PASS, WRONG, body.as_str()] {
        assert!(!log.contains(secret), "the log has a secret");
    }
    // Debug output of the key hides the private key.
    assert!(!format!("{:?}", k.key).contains(&body));
}

/// A fixture whose `ssh-add` fails for `-d` while the file `fail-remove` exists.
fn fixture_with_failing_remove() -> (Fixture, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("psh")
        .tempdir_in("/tmp")
        .unwrap();
    let flag = dir.path().join("fail-remove");
    let script = dir.path().join("add.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"-d\" ] && [ -e '{}' ]; then exit 1; fi\nexec ssh-add \"$@\"\n",
            flag.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let root = dir.path().join("r");
    let agents = SshAgents::new(root.clone(), "ssh-agent".into(), script);
    agents
        .set_helper_program(Path::new(env!("CARGO_BIN_EXE_perry-runner")))
        .unwrap();
    (
        Fixture {
            _dir: dir,
            root,
            agents,
        },
        flag,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_removal_is_reported_and_tried_again() {
    need_ssh!();
    let (f, flag) = fixture_with_failing_remove();
    let keys = tempfile::tempdir().unwrap();
    let old = make_key(keys.path(), "old", None);
    let keep = make_key(keys.path(), "keep", None);
    let ttl = Duration::from_secs(3600);
    f.agents
        .set_workspace_keys(vec![old.key.clone(), keep.key.clone()], ttl)
        .await
        .unwrap();
    assert_eq!(loaded(&f.agents, None).len(), 2);
    std::fs::write(&flag, "1").unwrap();
    // The key `old` leaves the list, but ssh-add cannot remove it: an error, and the next call
    // tries again.
    let result = f
        .agents
        .set_workspace_keys(vec![keep.key.clone()], ttl)
        .await;
    assert!(result.is_err(), "the failure must show");
    assert!(loaded(&f.agents, None).contains(&old.key.fingerprint));
    std::fs::remove_file(&flag).unwrap();
    f.agents
        .set_workspace_keys(vec![keep.key.clone()], ttl)
        .await
        .unwrap();
    assert_eq!(loaded(&f.agents, None), vec![keep.key.fingerprint.clone()]);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_that_is_removed_during_the_unlock_does_not_stay_in_the_agent() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let locked = make_key(keys.path(), "locked", Some(PASS));
    let other = make_key(keys.path(), "other", None);
    let ttl = Duration::from_secs(3600);
    f.agents
        .set_workspace_keys(vec![locked.key.clone()], ttl)
        .await
        .unwrap();
    // The asker removes the locked key from the list while the dialog is open.
    let agents = f.agents.clone();
    let replacement = other.key.clone();
    let ask: AskFn = Arc::new(move |_, _, _| {
        let agents = agents.clone();
        let replacement = replacement.clone();
        Box::pin(async move {
            agents
                .set_workspace_keys(vec![replacement], Duration::from_secs(3600))
                .await
                .unwrap();
            Ok(PASS.to_owned())
        })
    });
    f.agents.set_asker(ask);
    let session = SessionId::new();
    let slot = slot0(&f.agents, session);
    let out = run_in_env(&f.agents, session, "ssh-add", &unlock_args(&slot, "3600"));
    assert!(!out.status.success());
    assert_eq!(loaded(&f.agents, None), vec![other.key.fingerprint.clone()]);
    f.agents.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_runner_on_the_same_root_keeps_the_agents_of_the_first() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let plain = make_key(keys.path(), "plain", None);
    f.agents
        .set_workspace_keys(vec![plain.key.clone()], Duration::from_secs(3600))
        .await
        .unwrap();
    let before = loaded(&f.agents, None);
    assert_eq!(before.len(), 1);
    let helper_before = std::fs::read_to_string(f.agents.helper()).unwrap();
    let env = f.agents.env_for(None, ProcKind::Pi);
    let dir = PathBuf::from(&env["PERRY_SSH_DIR"]);

    // A second service on the same root runs with the agents off. It changes nothing.
    let second = SshAgents::new(f.root.clone(), "ssh-agent".into(), "ssh-add".into());
    assert!(
        second
            .set_workspace_keys(vec![plain.key.clone()], Duration::from_secs(60))
            .await
            .is_err()
    );
    assert!(second.set_helper_program(Path::new("/bin/false")).is_err());
    assert!(second.env_for(None, ProcKind::Pi).is_empty());
    second.shutdown().await;
    drop(second);

    assert!(dir.join("agent.sock").exists());
    assert_eq!(loaded(&f.agents, None), before);
    assert_eq!(
        std::fs::read_to_string(f.agents.helper()).unwrap(),
        helper_before
    );
    assert!(f.root.join("askpass.sock").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_root_is_free_again_after_the_owner_ends() {
    need_ssh!();
    let f = fixture();
    let Fixture { _dir, root, agents } = f;
    agents.shutdown().await;
    drop(agents);
    // A child that another test forks at this moment can hold the lock until its `exec`. So
    // the root can be busy for a short time.
    let mut again = None;
    for _ in 0..100 {
        let candidate = SshAgents::new(root.clone(), "ssh-agent".into(), "ssh-add".into());
        if candidate.helper().exists() && candidate.env_for(None, ProcKind::Pi).is_empty() {
            let keys = tempfile::tempdir().unwrap();
            let plain = make_key(keys.path(), "probe", None);
            if candidate
                .set_workspace_keys(vec![plain.key], Duration::from_secs(60))
                .await
                .is_ok()
            {
                again = Some(candidate);
                break;
            }
        }
        drop(candidate);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(again.is_some(), "the root is free after the owner ends");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_agent_directory_and_helper_come_back() {
    need_ssh!();
    let f = fixture();
    let keys = tempfile::tempdir().unwrap();
    let plain = make_key(keys.path(), "plain", None);
    let locked = make_key(keys.path(), "locked", Some(PASS));
    let ttl = Duration::from_secs(3600);
    let list = vec![plain.key.clone(), locked.key.clone()];
    f.agents
        .set_workspace_keys(list.clone(), ttl)
        .await
        .unwrap();
    let env = f.agents.env_for(None, ProcKind::Pi);
    let dir = PathBuf::from(&env["PERRY_SSH_DIR"]);
    // Someone removes the directory (the agent keeps running without its socket) and the helper.
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_file(f.agents.helper()).unwrap();
    f.agents.set_workspace_keys(list, ttl).await.unwrap();
    // The path that running processes have works again.
    assert_eq!(f.agents.env_for(None, ProcKind::Pi), env);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert_eq!(loaded(&f.agents, None), vec![plain.key.fingerprint.clone()]);
    assert!(dir.join("slot0").exists());
    let script = std::fs::read_to_string(f.agents.helper()).unwrap();
    assert!(script.contains("perry-runner"), "{script}");
}
