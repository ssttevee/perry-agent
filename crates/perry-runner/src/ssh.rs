//! SSH agents of the runner (WI-164, design-v11 section 3).
//!
//! The runner starts one `ssh-agent` for the workspace (the instance keys and the workspace
//! keys) and one for each private session that has user keys of its owner. A pi process and a
//! terminal get `SSH_AUTH_SOCK` of the agent of their session ([`SshAgents::env_for`]).
//!
//! # Keys
//!
//! - A key without a passphrase goes into the agent through the standard input of `ssh-add`.
//!   It is never a file.
//! - A key with a passphrase stays encrypted. It is a file `slot<N>` (mode 0600) in the private
//!   directory of the agent, with its public key in `slot<N>.pub`. The system `ssh_config` of the
//!   image names `IdentityFile ${PERRY_SSH_DIR}/slot0` to `slot15`, so ssh finds the file. When
//!   ssh needs the key, it asks the helper (`SSH_ASKPASS`) for the passphrase.
//!
//! # The unlock
//!
//! ssh starts the helper (`perry-runner ssh-askpass`). The helper sends the prompt and the
//! session of its process to the socket of the runner, and the runner asks the server for the
//! passphrase (`RunnerRequest::SshUnlock`, which shows a dialog to the acting user). Then the
//! runner checks the passphrase with `ssh-add -t <ttl> slotN`. That puts the unlocked key into
//! the agent for the time `unlock_ttl`. For this check the runner starts `ssh-add` with a
//! one-use grant: the helper of `ssh-add` gets the passphrase from the runner and the
//! passphrase is never in an argument, an environment variable, a file or a log. A wrong
//! passphrase gets one more try. Then the helper fails, and ssh goes on without the key.
//!
//! The helper answers only for the prompt of a key file of its own agent. It refuses all other
//! prompts (a password, a host key question).
//!
//! # Limit
//!
//! All sessions of a workspace run in one container with one user. A shell can find the socket
//! of another agent or the key files. This code makes sure that Perry never gives a user key to
//! a shared session, but it cannot stop a shell that looks for the files (design-v10 section
//! 2.2). The agent of a private session is stopped and its files are removed when the session
//! becomes shared.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::io::{BufRead, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use perry_protocol::SessionId;
use perry_protocol::runner::RunnerSshKey;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::backend::EnvHook;

/// The most keys with a passphrase for one agent (the slots of the system `ssh_config`).
pub const MAX_SLOTS: usize = 16;
/// The default time that an unlocked key stays in an agent.
pub const DEFAULT_UNLOCK_TTL: Duration = Duration::from_secs(3600);
/// The time that the passphrase of a good unlock stays in memory for a second ssh call that
/// waited for the same key.
const RECENT_FOR: Duration = Duration::from_secs(2);
/// The time that `ssh-add` has to load a key.
const ADD_TIMEOUT: Duration = Duration::from_secs(30);
/// The time that a new agent has to make its socket.
const AGENT_START_TIMEOUT: Duration = Duration::from_secs(5);
/// The time that the helper has to send its request line.
const HELPER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest request line of the helper.
const MAX_LINE: usize = 8 * 1024;
/// How many times `ssh-add` can ask the helper for one grant (it asks 3 times for a wrong
/// passphrase).
const GRANT_USES: u32 = 3;

/// Why a passphrase was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockError {
    /// The user cancelled the dialog, or a rule refused the unlock.
    Denied(String),
    /// Nobody answered in time.
    Timeout(String),
    /// The session or the connection ended.
    Cancelled(String),
    /// Any other failure.
    Failed(String),
}

impl std::fmt::Display for UnlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnlockError::Denied(m)
            | UnlockError::Timeout(m)
            | UnlockError::Cancelled(m)
            | UnlockError::Failed(m) => f.write_str(m),
        }
    }
}

type AskFuture = Pin<Box<dyn Future<Output = Result<String, UnlockError>> + Send>>;

/// How the runner asks for a passphrase: the session, the id of the key and `true` for the
/// second try. The daemon sends `RunnerRequest::SshUnlock`.
pub type AskFn = Arc<dyn Fn(SessionId, String, bool) -> AskFuture + Send + Sync>;

/// An error of the agents.
#[derive(Debug, thiserror::Error)]
pub enum SshError {
    /// The agents cannot work here (no `ssh-agent`, no directory).
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Failed(String),
}

/// Which process asks for the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcKind {
    /// A pi process. It has no terminal, so ssh must use the helper for each prompt.
    Pi,
    /// A shell on a terminal. ssh asks on the terminal itself.
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum AgentId {
    Workspace,
    Session(SessionId),
}

#[derive(Clone)]
struct AgentEnv {
    dir: PathBuf,
    sock: PathBuf,
}

#[derive(Default)]
struct View {
    workspace: Option<AgentEnv>,
    sessions: HashMap<SessionId, AgentEnv>,
}

struct Agent {
    dir: PathBuf,
    sock: PathBuf,
    child: tokio::process::Child,
    /// The fingerprints that the runner put into the agent.
    loaded: BTreeSet<String>,
    /// The public key of each fingerprint that the agent knows, to remove it later.
    public: BTreeMap<String, String>,
    /// The key with a passphrase of each slot: its id and its fingerprint.
    slots: Vec<Option<(String, String)>>,
}

#[derive(Default)]
struct State {
    workspace_keys: Vec<RunnerSshKey>,
    session_keys: HashMap<SessionId, Vec<RunnerSshKey>>,
    agents: HashMap<AgentId, Agent>,
}

struct Grant {
    passphrase: String,
    uses_left: u32,
}

/// One lock for each key slot, so two ssh calls for one key ask once.
type UnlockLocks = HashMap<(PathBuf, usize), Arc<tokio::sync::Mutex<()>>>;

struct Inner {
    root: PathBuf,
    helper: PathBuf,
    socket: PathBuf,
    agent_bin: PathBuf,
    add_bin: PathBuf,
    ask: Mutex<Option<AskFn>>,
    ttl_secs: std::sync::atomic::AtomicU64,
    state: tokio::sync::Mutex<State>,
    view: Mutex<View>,
    grants: Mutex<HashMap<String, Grant>>,
    recent: Mutex<HashMap<(PathBuf, usize), (String, Instant)>>,
    unlock_locks: Mutex<UnlockLocks>,
    /// The program that the helper script starts.
    helper_program: Mutex<PathBuf>,
    /// The lock on the root. Another runner on the same root cannot get it, so it cannot stop
    /// or remove our agents. It stays until the agents end.
    _lock: Option<std::fs::File>,
    /// `false` when the socket or the helper could not be made, or when another process owns
    /// the root.
    ready: bool,
}

/// The ssh-agents of the runner. Cloning is cheap.
#[derive(Clone)]
pub struct SshAgents {
    inner: Arc<Inner>,
}

impl SshAgents {
    /// Make the agent service. `root` is a private directory for the agent directories, the
    /// helper and its socket. Call it inside a Tokio runtime. Stale agents of an earlier run are
    /// stopped and their directories removed.
    pub fn new(root: PathBuf, agent_bin: PathBuf, add_bin: PathBuf) -> Self {
        let socket = root.join("askpass.sock");
        let helper = root.join("askpass");
        let program = std::env::current_exe().unwrap_or_default();
        let (ready, lock) = match prepare_root(&root, &helper, &program) {
            Ok(lock) => (true, Some(lock)),
            Err(PrepareError::Busy) => {
                tracing::warn!(
                    root = %root.display(),
                    "the SSH agents are off: another process uses this directory"
                );
                (false, None)
            }
            Err(PrepareError::Io(err)) => {
                tracing::warn!(%err, "the SSH agents are off: the directory cannot be made");
                (false, None)
            }
        };
        let inner = Arc::new(Inner {
            root,
            helper,
            socket,
            agent_bin,
            add_bin,
            ask: Mutex::new(None),
            ttl_secs: std::sync::atomic::AtomicU64::new(DEFAULT_UNLOCK_TTL.as_secs()),
            state: Default::default(),
            view: Default::default(),
            grants: Default::default(),
            recent: Default::default(),
            unlock_locks: Default::default(),
            helper_program: Mutex::new(program),
            _lock: lock,
            ready,
        });
        let this = Self { inner };
        if ready {
            this.serve();
        }
        this
    }

    /// Set how the runner asks the server for a passphrase.
    pub fn set_asker(&self, ask: AskFn) {
        *self.inner.ask.lock().expect("ask lock") = Some(ask);
    }

    /// The path of the helper that ssh starts as `SSH_ASKPASS`.
    pub fn helper(&self) -> &Path {
        &self.inner.helper
    }

    /// The path of the socket of the helper.
    pub fn socket(&self) -> &Path {
        &self.inner.socket
    }

    /// Use another program for the helper script. A test uses it, because the test binary is
    /// not `perry-runner`.
    pub fn set_helper_program(&self, program: &Path) -> Result<(), SshError> {
        self.unavailable()?;
        *self.inner.helper_program.lock().expect("helper lock") = program.to_owned();
        write_helper(&self.inner.helper, program).map_err(|e| SshError::Failed(e.to_string()))
    }

    /// Write the helper script again when the file is missing or points to another program.
    fn restore_helper(&self) {
        let program = self
            .inner
            .helper_program
            .lock()
            .expect("helper lock")
            .clone();
        let current = std::fs::read_to_string(&self.inner.helper).ok();
        if current.as_deref() != Some(helper_script(&program).as_str())
            && let Err(err) = write_helper(&self.inner.helper, &program)
        {
            tracing::warn!(%err, "the SSH helper cannot be written again");
        }
    }

    fn unavailable(&self) -> Result<(), SshError> {
        if self.inner.ready {
            Ok(())
        } else {
            Err(SshError::Unavailable(
                "the SSH agents cannot start in this runner".to_owned(),
            ))
        }
    }

    /// Replace the keys of the workspace agent. A key that stays in the list stays in the agent
    /// (an unlock stays). `ttl` is the time that an unlocked key stays in an agent.
    pub async fn set_workspace_keys(
        &self,
        keys: Vec<RunnerSshKey>,
        ttl: Duration,
    ) -> Result<(), SshError> {
        self.unavailable()?;
        let ttl = if ttl.is_zero() {
            DEFAULT_UNLOCK_TTL
        } else {
            ttl
        };
        self.inner
            .ttl_secs
            .store(ttl.as_secs(), std::sync::atomic::Ordering::Relaxed);
        let mut state = self.inner.state.lock().await;
        state.workspace_keys = keys;
        self.sync_all(&mut state).await
    }

    /// Replace the user keys of a private session. An empty list removes the agent of the
    /// session.
    pub async fn set_session_keys(
        &self,
        session: SessionId,
        keys: Vec<RunnerSshKey>,
    ) -> Result<(), SshError> {
        self.unavailable()?;
        let mut state = self.inner.state.lock().await;
        if keys.is_empty() {
            state.session_keys.remove(&session);
            self.drop_agent(&mut state, AgentId::Session(session)).await;
            return Ok(());
        }
        state.session_keys.insert(session, keys);
        self.sync_one(&mut state, AgentId::Session(session)).await
    }

    /// Stop all agents and remove their files.
    pub async fn shutdown(&self) {
        if !self.inner.ready {
            // Another process owns the root. Its files are not ours.
            return;
        }
        let mut state = self.inner.state.lock().await;
        let ids: Vec<AgentId> = state.agents.keys().copied().collect();
        for id in ids {
            self.drop_agent(&mut state, id).await;
        }
        let _ = std::fs::remove_file(&self.inner.socket);
    }

    /// The environment of a process of `session`. A session with its own agent gets that agent.
    /// Any other session gets the workspace agent. With no agent the result is empty.
    pub fn env_for(&self, session: Option<SessionId>, kind: ProcKind) -> BTreeMap<String, String> {
        let view = self.inner.view.lock().expect("view lock");
        let agent = session
            .and_then(|s| view.sessions.get(&s))
            .or(view.workspace.as_ref());
        let mut env = BTreeMap::new();
        let Some(agent) = agent else { return env };
        env.insert("SSH_AUTH_SOCK".to_owned(), agent.sock.display().to_string());
        env.insert("PERRY_SSH_DIR".to_owned(), agent.dir.display().to_string());
        env.insert(
            "PERRY_SSH_SOCKET".to_owned(),
            self.inner.socket.display().to_string(),
        );
        env.insert(
            "SSH_ASKPASS".to_owned(),
            self.inner.helper.display().to_string(),
        );
        if let Some(session) = session {
            env.insert("PERRY_SSH_SESSION".to_owned(), session.to_string());
        }
        if kind == ProcKind::Pi {
            // A pi process has no terminal. Without this ssh would not use the helper.
            env.insert("SSH_ASKPASS_REQUIRE".to_owned(), "force".to_owned());
        }
        env
    }

    /// A hook for the environment of a pi process of `session`. The hook runs at each start of
    /// the process, so a restart gets the agent of that time. The values of the agent win over
    /// the values of `inner`.
    pub fn hook(&self, session: SessionId, inner: Option<EnvHook>) -> EnvHook {
        let this = self.clone();
        EnvHook(Arc::new(move || {
            let mut env = inner.as_ref().map(|h| (h.0)()).unwrap_or_default();
            env.extend(this.env_for(Some(session), ProcKind::Pi));
            env
        }))
    }

    // ---- agents ----

    async fn sync_all(&self, state: &mut State) -> Result<(), SshError> {
        let mut first_error = None;
        let mut ids = vec![AgentId::Workspace];
        ids.extend(state.session_keys.keys().map(|s| AgentId::Session(*s)));
        for id in ids {
            if let Err(err) = self.sync_one(state, id).await {
                first_error.get_or_insert(err);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// The keys that an agent must hold. A private session also has the workspace keys. A key
    /// that two lists share (the same fingerprint) is there once.
    fn wanted(state: &State, id: AgentId) -> Vec<RunnerSshKey> {
        let mut out: Vec<RunnerSshKey> = state.workspace_keys.clone();
        if let AgentId::Session(s) = id
            && let Some(user) = state.session_keys.get(&s)
        {
            for key in user {
                if !out.iter().any(|k| k.fingerprint == key.fingerprint) {
                    out.push(key.clone());
                }
            }
        }
        out
    }

    async fn sync_one(&self, state: &mut State, id: AgentId) -> Result<(), SshError> {
        let want = Self::wanted(state, id);
        if want.is_empty() {
            self.drop_agent(state, id).await;
            return Ok(());
        }
        self.ensure_agent(state, id).await?;
        let result = self.reconcile(state, id, &want).await;
        self.publish_view(state);
        result
    }

    /// Update the view that `env_for` reads.
    fn publish_view(&self, state: &State) {
        let mut view = self.inner.view.lock().expect("view lock");
        view.workspace = state.agents.get(&AgentId::Workspace).map(|a| AgentEnv {
            dir: a.dir.clone(),
            sock: a.sock.clone(),
        });
        view.sessions = state
            .agents
            .iter()
            .filter_map(|(id, a)| match id {
                AgentId::Session(s) => Some((
                    *s,
                    AgentEnv {
                        dir: a.dir.clone(),
                        sock: a.sock.clone(),
                    },
                )),
                AgentId::Workspace => None,
            })
            .collect();
    }

    async fn drop_agent(&self, state: &mut State, id: AgentId) {
        if let Some(mut agent) = state.agents.remove(&id) {
            let _ = agent.child.start_kill();
            let _ = agent.child.wait().await;
            let _ = std::fs::remove_dir_all(&agent.dir);
        }
        self.inner
            .recent
            .lock()
            .expect("recent lock")
            .retain(|(dir, _), _| state.agents.values().any(|a| &a.dir == dir));
        self.publish_view(state);
    }

    async fn ensure_agent(&self, state: &mut State, id: AgentId) -> Result<(), SshError> {
        self.restore_helper();
        if let Some(agent) = state.agents.get_mut(&id) {
            let alive = matches!(agent.child.try_wait(), Ok(None));
            let files_ok = agent.dir.is_dir()
                && agent.sock.exists()
                && agent.slots.iter().enumerate().all(|(i, slot)| {
                    slot.is_none() || agent.dir.join(format!("slot{i}")).is_file()
                });
            if alive && files_ok {
                return Ok(());
            }
            // The agent died, or someone removed its directory or socket. Start a new agent in
            // the same directory: the socket path does not change, so the processes that run
            // keep working. The unlocked keys are gone. The slot files stay, unless the
            // directory was removed: then reconcile writes them again.
            tracing::warn!("an ssh-agent or its files are gone, the runner starts a new agent");
            let dir = agent.dir.clone();
            let sock = agent.sock.clone();
            // A slot with a missing file is written again by reconcile.
            let slots: Vec<Option<(String, String)>> = agent
                .slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    slot.clone()
                        .filter(|_| dir.join(format!("slot{i}")).is_file())
                })
                .collect();
            if alive {
                let _ = agent.child.start_kill();
                let _ = agent.child.wait().await;
            }
            let started = match make_private_dir(&dir) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&sock);
                    self.spawn_agent(&sock).await
                }
                Err(e) => Err(SshError::Failed(format!("cannot make a directory: {e}"))),
            };
            let child = match started {
                Ok(child) => child,
                Err(err) => {
                    // No agent runs now. Do not publish a socket that nobody serves.
                    state.agents.remove(&id);
                    self.publish_view(state);
                    return Err(err);
                }
            };
            if let Some(pid) = child.id() {
                let _ = std::fs::write(dir.join("pid"), pid.to_string());
            }
            state.agents.insert(
                id,
                Agent {
                    dir,
                    sock,
                    child,
                    loaded: BTreeSet::new(),
                    public: BTreeMap::new(),
                    slots,
                },
            );
            return Ok(());
        }
        let name = random_hex(8).map_err(SshError::Failed)?;
        let dir = self.inner.root.join(format!("a-{name}"));
        make_private_dir(&dir)
            .map_err(|e| SshError::Failed(format!("cannot make a directory: {e}")))?;
        let sock = dir.join("agent.sock");
        let child = match self.spawn_agent(&sock).await {
            Ok(child) => child,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(err);
            }
        };
        if let Some(pid) = child.id() {
            let _ = std::fs::write(dir.join("pid"), pid.to_string());
        }
        state.agents.insert(
            id,
            Agent {
                dir,
                sock,
                child,
                loaded: BTreeSet::new(),
                public: BTreeMap::new(),
                slots: vec![None; MAX_SLOTS],
            },
        );
        Ok(())
    }

    async fn spawn_agent(&self, sock: &Path) -> Result<tokio::process::Child, SshError> {
        let mut cmd = tokio::process::Command::new(&self.inner.agent_bin);
        cmd.arg("-D")
            .arg("-a")
            .arg(sock)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SshError::Unavailable("ssh-agent is not installed in this runner".to_owned())
            } else {
                SshError::Failed(format!("cannot start ssh-agent: {e}"))
            }
        })?;
        let start = Instant::now();
        loop {
            if sock.exists() {
                return Ok(child);
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(SshError::Failed(format!(
                    "ssh-agent ended at the start ({status})"
                )));
            }
            if start.elapsed() > AGENT_START_TIMEOUT {
                let _ = child.start_kill();
                return Err(SshError::Failed(
                    "ssh-agent did not make its socket".to_owned(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Make the agent hold what it must hold. It removes keys that left the list, adds keys
    /// without a passphrase, and writes the slot files of keys with a passphrase.
    async fn reconcile(
        &self,
        state: &mut State,
        id: AgentId,
        want: &[RunnerSshKey],
    ) -> Result<(), SshError> {
        let mut agent = state.agents.remove(&id).expect("the agent exists");
        let result = self.reconcile_agent(&mut agent, want).await;
        state.agents.insert(id, agent);
        result
    }

    async fn reconcile_agent(
        &self,
        agent: &mut Agent,
        want: &[RunnerSshKey],
    ) -> Result<(), SshError> {
        let want_fps: BTreeSet<&str> = want.iter().map(|k| k.fingerprint.as_str()).collect();
        let want_ids: BTreeSet<&str> = want.iter().map(|k| k.id.as_str()).collect();
        // 1. Remove what left the list.
        let gone: Vec<String> = agent
            .public
            .keys()
            .filter(|fp| !want_fps.contains(fp.as_str()))
            .cloned()
            .collect();
        let mut removal_error = None;
        for fp in gone {
            let Some(public) = agent.public.get(&fp).cloned() else {
                continue;
            };
            if self
                .remove_from_agent(&agent.dir, &agent.sock, &public)
                .await
            {
                agent.public.remove(&fp);
                agent.loaded.remove(&fp);
            } else {
                // The agent can still use the key. Keep it in the list, so the next change
                // tries again, and tell the server.
                removal_error.get_or_insert(SshError::Failed(
                    "ssh-add could not remove a key from the agent".to_owned(),
                ));
            }
        }
        for (index, slot) in agent.slots.iter_mut().enumerate() {
            if let Some((id, _)) = slot
                && !want_ids.contains(id.as_str())
            {
                let _ = std::fs::remove_file(agent.dir.join(format!("slot{index}")));
                let _ = std::fs::remove_file(agent.dir.join(format!("slot{index}.pub")));
                *slot = None;
            }
        }
        // 2. Add what is new.
        let mut first_error = removal_error;
        for key in want {
            agent
                .public
                .insert(key.fingerprint.clone(), key.public_key.clone());
            if key.has_passphrase {
                if agent
                    .slots
                    .iter()
                    .any(|s| s.as_ref().is_some_and(|(id, _)| id == &key.id))
                {
                    continue;
                }
                let Some(index) = agent.slots.iter().position(Option::is_none) else {
                    tracing::warn!(
                        key = %key.name,
                        "an agent has more keys with a passphrase than slots, a key is skipped"
                    );
                    continue;
                };
                let private = ensure_newline(&key.private_key.0);
                let public = format!("{}\n", key.public_key);
                let written = write_private(&agent.dir.join(format!("slot{index}")), &private)
                    .and_then(|()| {
                        write_private(&agent.dir.join(format!("slot{index}.pub")), &public)
                    });
                match written {
                    Ok(()) => agent.slots[index] = Some((key.id.clone(), key.fingerprint.clone())),
                    Err(err) => {
                        first_error.get_or_insert(SshError::Failed(format!(
                            "cannot write a key file: {err}"
                        )));
                    }
                }
            } else if !agent.loaded.contains(&key.fingerprint) {
                let private = ensure_newline(&key.private_key.0);
                match self
                    .run_add(&agent.sock, &["-"], Some(private.as_bytes()))
                    .await
                {
                    Ok(out) if out.status.success() => {
                        agent.loaded.insert(key.fingerprint.clone());
                    }
                    Ok(_) => {
                        tracing::warn!(key = %key.name, "ssh-add did not load a key");
                        first_error.get_or_insert(SshError::Failed(format!(
                            "ssh-add could not load the key `{}`",
                            key.name
                        )));
                    }
                    Err(err) => {
                        first_error.get_or_insert(err);
                    }
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Take a key out of an agent. `true` when the agent does not hold it any more (it can have
    /// left by itself when its time ended).
    async fn remove_from_agent(&self, dir: &Path, sock: &Path, public: &str) -> bool {
        let file = dir.join("remove.pub");
        if std::fs::write(&file, format!("{public}\n")).is_ok() {
            let out = self
                .run_add(sock, &["-d", &file.display().to_string()], None)
                .await;
            let _ = std::fs::remove_file(&file);
            if out.is_ok_and(|o| o.status.success()) {
                return true;
            }
        }
        !self.agent_holds(sock, public).await
    }

    /// Whether an agent holds a key. An error counts as `true`: the caller must not think that
    /// a key is gone when it does not know.
    async fn agent_holds(&self, sock: &Path, public: &str) -> bool {
        let Some(body) = public.split_whitespace().nth(1) else {
            return true;
        };
        match self.run_add(sock, &["-L"], None).await {
            Ok(out) => String::from_utf8_lossy(&out.stdout).contains(body),
            Err(_) => true,
        }
    }

    /// Run `ssh-add` against an agent. The standard input is `stdin` or empty. It never asks
    /// for a passphrase.
    async fn run_add(
        &self,
        sock: &Path,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<std::process::Output, SshError> {
        let mut cmd = tokio::process::Command::new(&self.inner.add_bin);
        cmd.args(args)
            .env("SSH_AUTH_SOCK", sock)
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SshError::Unavailable("ssh-add is not installed in this runner".to_owned())
            } else {
                SshError::Failed(format!("cannot start ssh-add: {e}"))
            }
        })?;
        if let (Some(bytes), Some(mut input)) = (stdin, child.stdin.take()) {
            let _ = input.write_all(bytes).await;
            let _ = input.shutdown().await;
        }
        match tokio::time::timeout(ADD_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(out)) => Ok(out),
            Ok(Err(e)) => Err(SshError::Failed(format!("ssh-add failed: {e}"))),
            Err(_) => Err(SshError::Failed("ssh-add took too long".to_owned())),
        }
    }

    // ---- the helper socket ----

    fn serve(&self) {
        let listener = match bind_socket(&self.inner.socket) {
            Ok(l) => l,
            Err(err) => {
                tracing::warn!(%err, "the SSH helper socket cannot be made, locked keys cannot unlock");
                return;
            }
        };
        // The task holds a weak reference: it must not keep the agents and the lock alive when
        // the owner drops them.
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Some(inner) = weak.upgrade() else { break };
                let this = SshAgents { inner };
                tokio::spawn(async move { this.serve_one(stream).await });
            }
        });
    }

    async fn serve_one(&self, stream: tokio::net::UnixStream) {
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read.take(MAX_LINE as u64));
        let mut line = String::new();
        // A client that sends no line must not keep the service alive.
        let read = tokio::time::timeout(HELPER_READ_TIMEOUT, reader.read_line(&mut line))
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("timeout")));
        let answer = match read {
            Ok(n) if n > 0 && line.ends_with('\n') => {
                match serde_json::from_str::<AskRequest>(&line) {
                    Ok(req) => match self.answer(req).await {
                        Ok(secret) => AskResponse {
                            secret: Some(secret),
                            error: None,
                        },
                        Err(error) => AskResponse {
                            secret: None,
                            error: Some(error),
                        },
                    },
                    Err(_) => AskResponse::error("the request is not valid"),
                }
            }
            _ => AskResponse::error("the request is not valid"),
        };
        // The line is dropped here. It can hold nothing secret: the helper sends none.
        let mut out = serde_json::to_vec(&answer).unwrap_or_default();
        out.push(b'\n');
        let _ = write.write_all(&out).await;
        let _ = write.shutdown().await;
    }

    /// The answer to one request of the helper.
    async fn answer(&self, req: AskRequest) -> Result<String, String> {
        if let Some(grant) = &req.grant {
            return self.use_grant(grant);
        }
        let session: SessionId = req
            .session
            .parse()
            .map_err(|_| "the process has no session".to_owned())?;
        let slot = parse_prompt(&req.prompt, &req.dir)
            .ok_or_else(|| "Perry unlocks only the passphrase of its own SSH keys".to_owned())?;
        let dir = PathBuf::from(&req.dir);
        let target = self.find_slot(&dir, slot, session).await?;
        let lock = self
            .inner
            .unlock_locks
            .lock()
            .expect("unlock locks")
            .entry((dir.clone(), slot))
            .or_default()
            .clone();
        let _guard = lock.lock().await;
        if let Some(pass) = self.recent_passphrase(&dir, slot) {
            return Ok(pass);
        }
        let ask = self
            .inner
            .ask
            .lock()
            .expect("ask lock")
            .clone()
            .ok_or_else(|| "this runner cannot ask for a passphrase".to_owned())?;
        for attempt in 0..2 {
            let passphrase = ask(session, target.key_id.clone(), attempt > 0)
                .await
                .map_err(|e| e.to_string())?;
            match self.try_unlock(&target, session, &passphrase).await? {
                true => {
                    self.inner
                        .recent
                        .lock()
                        .expect("recent lock")
                        .insert((dir.clone(), slot), (passphrase.clone(), Instant::now()));
                    return Ok(passphrase);
                }
                false => continue,
            }
        }
        Err("the passphrase was wrong".to_owned())
    }

    fn recent_passphrase(&self, dir: &Path, slot: usize) -> Option<String> {
        let mut recent = self.inner.recent.lock().expect("recent lock");
        recent.retain(|_, (_, at)| at.elapsed() < RECENT_FOR);
        recent
            .get(&(dir.to_path_buf(), slot))
            .map(|(p, _)| p.clone())
    }

    fn use_grant(&self, token: &str) -> Result<String, String> {
        let mut grants = self.inner.grants.lock().expect("grants lock");
        let Some(grant) = grants.get_mut(token) else {
            return Err("the grant is not valid".to_owned());
        };
        if grant.uses_left == 0 {
            grants.remove(token);
            return Err("the grant is used".to_owned());
        }
        grant.uses_left -= 1;
        Ok(grant.passphrase.clone())
    }

    /// Find the key of a slot, and check that the process may ask for it. A private session
    /// agent answers only for its own session. The workspace agent answers for any session of
    /// the workspace (it holds no user key).
    async fn find_slot(
        &self,
        dir: &Path,
        slot: usize,
        session: SessionId,
    ) -> Result<SlotTarget, String> {
        let state = self.inner.state.lock().await;
        let (id, agent) = state
            .agents
            .iter()
            .find(|(_, a)| a.dir == dir)
            .ok_or_else(|| "this agent does not exist".to_owned())?;
        if let AgentId::Session(owner) = id
            && *owner != session
        {
            return Err("this key belongs to another session".to_owned());
        }
        let (key_id, fingerprint) = agent
            .slots
            .get(slot)
            .and_then(Clone::clone)
            .ok_or_else(|| "this key slot is empty".to_owned())?;
        Ok(SlotTarget {
            public: agent.public.get(&fingerprint).cloned().unwrap_or_default(),
            dir: agent.dir.clone(),
            sock: agent.sock.clone(),
            slot,
            key_id,
            fingerprint,
        })
    }

    /// Check a passphrase and load the key for the time `unlock_ttl`: `ssh-add -t <ttl>` with a
    /// grant. `Ok(false)` is a wrong passphrase.
    async fn try_unlock(
        &self,
        target: &SlotTarget,
        session: SessionId,
        passphrase: &str,
    ) -> Result<bool, String> {
        let token = random_hex(16)?;
        self.inner.grants.lock().expect("grants lock").insert(
            token.clone(),
            Grant {
                passphrase: passphrase.to_owned(),
                uses_left: GRANT_USES,
            },
        );
        let ttl = self
            .inner
            .ttl_secs
            .load(std::sync::atomic::Ordering::Relaxed)
            .to_string();
        let file = target.dir.join(format!("slot{}", target.slot));
        let mut cmd = tokio::process::Command::new(&self.inner.add_bin);
        cmd.arg("-t")
            .arg(&ttl)
            .arg(&file)
            .env("SSH_AUTH_SOCK", &target.sock)
            .env("SSH_ASKPASS", &self.inner.helper)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("PERRY_SSH_SOCKET", &self.inner.socket)
            .env("PERRY_SSH_GRANT", &token)
            .env("PERRY_SSH_DIR", &target.dir)
            .env("PERRY_SSH_SESSION", session.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = match cmd.spawn() {
            Ok(child) => tokio::time::timeout(ADD_TIMEOUT, child.wait_with_output()).await,
            Err(e) => {
                self.inner
                    .grants
                    .lock()
                    .expect("grants lock")
                    .remove(&token);
                return Err(format!("cannot start ssh-add: {e}"));
            }
        };
        self.inner
            .grants
            .lock()
            .expect("grants lock")
            .remove(&token);
        let output = match output {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(format!("ssh-add failed: {e}")),
            Err(_) => return Err("ssh-add took too long".to_owned()),
        };
        if output.status.success() {
            // The agent can have been dropped during the wait (the session became shared).
            let mut state = self.inner.state.lock().await;
            match state.agents.values_mut().find(|a| a.dir == target.dir) {
                Some(agent) => {
                    // A change of the key list can have removed the key during the unlock.
                    // Then `ssh-add` has loaded a key that must not be there.
                    let same = agent
                        .slots
                        .get(target.slot)
                        .and_then(Option::as_ref)
                        .is_some_and(|(id, fp)| id == &target.key_id && fp == &target.fingerprint);
                    if same {
                        agent.loaded.insert(target.fingerprint.clone());
                        return Ok(true);
                    }
                    let (dir, sock) = (agent.dir.clone(), agent.sock.clone());
                    let removed = self.remove_from_agent(&dir, &sock, &target.public).await;
                    if !removed {
                        tracing::warn!("a removed key could not be taken out of an agent");
                    }
                    return Err("the key was removed during the unlock".to_owned());
                }
                None => return Err("the agent ended during the unlock".to_owned()),
            }
        }
        let text = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        // A failure of the agent or the file is not a wrong passphrase. Any other failure is:
        // ssh-add words it in different ways.
        let broken = [
            "authentication agent",
            "error connecting",
            "no such file",
            "agent refused",
            "invalid format",
        ];
        if broken.iter().any(|m| text.contains(m)) {
            tracing::warn!("ssh-add could not load a key file");
            Err("ssh-add could not load the key".to_owned())
        } else {
            Ok(false)
        }
    }

    /// The slot files and agents that exist now. For the tests.
    #[doc(hidden)]
    pub async fn agent_dirs(&self) -> Vec<PathBuf> {
        let state = self.inner.state.lock().await;
        let mut dirs: Vec<PathBuf> = state.agents.values().map(|a| a.dir.clone()).collect();
        dirs.sort();
        dirs
    }
}

struct SlotTarget {
    dir: PathBuf,
    sock: PathBuf,
    slot: usize,
    key_id: String,
    fingerprint: String,
    public: String,
}

/// The request of the helper, one JSON line.
#[derive(Debug, Serialize, Deserialize)]
struct AskRequest {
    dir: String,
    #[serde(default)]
    session: String,
    #[serde(default)]
    prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant: Option<String>,
}

/// The answer to the helper, one JSON line.
#[derive(Serialize, Deserialize)]
struct AskResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl AskResponse {
    fn error(text: &str) -> Self {
        Self {
            secret: None,
            error: Some(text.to_owned()),
        }
    }
}

/// Read the slot number from the prompt of ssh. The prompt must ask for the passphrase of
/// `<dir>/slot<N>`. All other prompts give `None`: a password, a host key question or the
/// passphrase of another file.
fn parse_prompt(prompt: &str, dir: &str) -> Option<usize> {
    let rest = prompt.trim().strip_prefix("Enter passphrase for")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("key").map_or(rest, str::trim_start);
    let rest = rest.trim_end_matches(':').trim_end();
    let rest = rest.trim_matches(|c| c == '\'' || c == '"');
    let number = rest.strip_prefix(dir)?.strip_prefix("/slot")?;
    if number.is_empty() || number.len() > 2 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let slot: usize = number.parse().ok()?;
    (slot < MAX_SLOTS).then_some(slot)
}

fn ensure_newline(text: &str) -> String {
    if text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| format!("no random bytes: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Write a file with mode 0600. It refuses to replace a file that is a symbolic link.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

fn helper_script(program: &Path) -> String {
    let quoted = program.display().to_string().replace('\'', "'\\''");
    format!("#!/bin/sh\nexec '{quoted}' ssh-askpass \"$@\"\n")
}

fn write_helper(path: &Path, program: &Path) -> std::io::Result<()> {
    let script = helper_script(program);
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)?;
    file.write_all(script.as_bytes())?;
    file.sync_all()
}

/// Why the root is not ready.
enum PrepareError {
    /// A live process holds the lock of the root.
    Busy,
    Io(std::io::Error),
}

impl From<std::io::Error> for PrepareError {
    fn from(err: std::io::Error) -> Self {
        PrepareError::Io(err)
    }
}

/// Make the root directory and take its lock. Then stop the agents of an earlier run and write
/// the helper script. When another live process holds the lock, nothing in the root changes.
fn prepare_root(root: &Path, helper: &Path, program: &Path) -> Result<std::fs::File, PrepareError> {
    make_private_dir(root)?;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(root.join("lock"))?;
    match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(err) if err == rustix::io::Errno::WOULDBLOCK => return Err(PrepareError::Busy),
        Err(err) => return Err(PrepareError::Io(err.into())),
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stop_stale_agent(&path);
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
    write_helper(helper, program)?;
    Ok(lock)
}

/// Stop the agent of a directory that an earlier run of the runner left. The pid file is
/// trusted only when the process is an `ssh-agent`, because the number can belong to another
/// process now.
fn stop_stale_agent(dir: &Path) {
    let Ok(text) = std::fs::read_to_string(dir.join("pid")) else {
        return;
    };
    let Ok(pid) = text.trim().parse::<i32>() else {
        return;
    };
    if process_name(pid).as_deref() == Some("ssh-agent") {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
}

/// The name of a process: `/proc` on Linux, `ps` on other systems. `None` when it is not known.
fn process_name(pid: i32) -> Option<String> {
    if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        return Some(comm.trim().to_owned());
    }
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let name = Path::new(&text).file_name()?.to_str()?.to_owned();
    (!name.is_empty()).then_some(name)
}

fn bind_socket(path: &Path) -> std::io::Result<tokio::net::UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    tokio::net::UnixListener::from_std(listener)
}

// ---- the helper program ----

/// The program that ssh starts as `SSH_ASKPASS` (`perry-runner ssh-askpass <prompt>`). It sends
/// the prompt to the runner and prints the passphrase that the runner gives. It returns the exit
/// code. A message for the user goes to the standard error. The passphrase never goes there.
pub fn askpass_main(args: &[String]) -> i32 {
    let prompt = args.first().cloned().unwrap_or_default();
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let socket = env("PERRY_SSH_SOCKET");
    if socket.is_empty() {
        eprintln!("perry: this process has no SSH key service");
        return 1;
    }
    let request = AskRequest {
        dir: env("PERRY_SSH_DIR"),
        session: env("PERRY_SSH_SESSION"),
        prompt,
        grant: Some(env("PERRY_SSH_GRANT")).filter(|g| !g.is_empty()),
    };
    match askpass_call(&socket, &request) {
        Ok(AskResponse {
            secret: Some(secret),
            ..
        }) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(secret.as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            0
        }
        Ok(AskResponse { error, .. }) => {
            eprintln!(
                "perry: {}",
                error.unwrap_or_else(|| "no passphrase".to_owned())
            );
            1
        }
        Err(err) => {
            eprintln!("perry: cannot reach the runner: {err}");
            1
        }
    }
}

fn askpass_call(socket: &str, request: &AskRequest) -> std::io::Result<AskResponse> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    // The runner can wait for the user for 5 minutes for each try, and the runner asks twice.
    stream.set_read_timeout(Some(Duration::from_secs(13 * 60)))?;
    let mut line = serde_json::to_vec(request).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reader = std::io::BufReader::new(stream);
    let mut answer = String::new();
    reader.read_line(&mut answer)?;
    serde_json::from_str(&answer).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_of_ssh_gives_the_slot() {
        let dir = "/tmp/perry-ssh/a-1";
        for prompt in [
            "Enter passphrase for /tmp/perry-ssh/a-1/slot3: ",
            "Enter passphrase for key '/tmp/perry-ssh/a-1/slot3': ",
            "Enter passphrase for \"/tmp/perry-ssh/a-1/slot3\": ",
        ] {
            assert_eq!(parse_prompt(prompt, dir), Some(3), "{prompt}");
        }
        assert_eq!(
            parse_prompt("Enter passphrase for /tmp/perry-ssh/a-1/slot15: ", dir),
            Some(15)
        );
    }

    #[test]
    fn other_prompts_are_refused() {
        let dir = "/tmp/perry-ssh/a-1";
        for prompt in [
            "user@host's password: ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "Enter passphrase for /home/me/.ssh/id_ed25519: ",
            "Enter passphrase for /tmp/perry-ssh/a-2/slot3: ",
            "Enter passphrase for /tmp/perry-ssh/a-1/slot16: ",
            "Enter passphrase for /tmp/perry-ssh/a-1/slot3x: ",
            "Enter passphrase for /tmp/perry-ssh/a-1/slot: ",
            "Enter passphrase for /tmp/perry-ssh/a-1/../a-2/slot1: ",
            "Enter passphrase for /tmp/perry-ssh/a-1/slot3/../../x: ",
            "",
        ] {
            assert_eq!(parse_prompt(prompt, dir), None, "{prompt}");
        }
    }

    #[test]
    fn a_session_without_an_agent_gets_no_environment() {
        let root = tempfile::tempdir().unwrap();
        // The service starts no process until it gets keys.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = rt.enter();
        let agents = SshAgents::new(
            root.path().join("ssh"),
            "ssh-agent".into(),
            "ssh-add".into(),
        );
        assert!(agents.env_for(None, ProcKind::Pi).is_empty());
        assert!(
            agents
                .env_for(Some(SessionId::new()), ProcKind::Terminal)
                .is_empty()
        );
    }

    #[test]
    fn the_unlock_error_text_has_no_extra_data() {
        let err = UnlockError::Denied("the user cancelled the dialog".to_owned());
        assert_eq!(err.to_string(), "the user cancelled the dialog");
    }
}
