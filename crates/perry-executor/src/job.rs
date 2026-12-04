//! One exec: receive the bundle, apply the snapshot, write forced files, run the command,
//! sync back (design-v6 section 6.1, "Execs").

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use perry_protocol::executor::{
    CHUNK_SIZE, DEFAULT_TIMEOUT_SECS, ExecutorToServer, ForcedFile, MAX_FORCED_FILES_BYTES,
    MAX_TIMEOUT_SECS, forced_path_is_valid, split_chunks,
};
use perry_protocol::{RequestId, SessionId, WorkspaceId};
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedMutexGuard, mpsc, watch};

use crate::checkouts::{Checkouts, Turn};
use crate::conn::Tx;
use crate::error::Error;
use crate::exec::{Outcome, ShellSpec, cancelled, run_command};
use crate::forced_files::write_forced_file;
use crate::git::{Git, ResultBundle, is_object_id};

/// Everything a job needs from the executor.
#[derive(Clone)]
pub struct JobCtx {
    pub tx: Tx,
    pub checkouts: Arc<Checkouts>,
    pub shell: ShellSpec,
    /// A directory for bundle files in transit.
    pub tmp_dir: PathBuf,
    /// The directory of the caches: `<root>/cache`. A command gets `<cache_root>/<workspace id>`
    /// as `PERRY_CACHE_DIR`. All sessions of a workspace share it.
    pub cache_root: PathBuf,
}

/// The fields of `exec_start`.
#[derive(Debug, Clone)]
pub struct StartReq {
    pub id: RequestId,
    pub workspace_id: WorkspaceId,
    pub session_id: SessionId,
    pub bundle_chunks: u32,
    pub snapshot: String,
    pub forced_files: Vec<ForcedFile>,
    pub command: Option<String>,
    pub timeout_s: u32,
    pub sync_back: bool,
    /// The settings of the server (`${NAME}` is not expanded yet).
    pub env: std::collections::BTreeMap<String, String>,
}

/// A chunk of the bundle: its index and its decoded bytes.
pub type BundleChunk = (u32, Vec<u8>);

#[derive(Default)]
struct Finished {
    code: Option<i32>,
    snapshot_applied: bool,
    error: Option<String>,
    result: Option<ResultBundle>,
}

impl Finished {
    fn failed(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

/// A file that is removed when the value is dropped.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Run an exec to its end. It sends `exec_output`, one `exec_exit` and the result chunks. It
/// holds the lock of the checkout until the last result chunk is sent.
pub async fn run_job(
    ctx: JobCtx,
    req: StartReq,
    turn: Turn,
    chunks: mpsc::UnboundedReceiver<BundleChunk>,
    cancel: watch::Receiver<bool>,
) {
    let started = Instant::now();
    let mut guard = None;
    let finished = job(&ctx, &req, turn, chunks, cancel, &mut guard).await;
    let duration_ms = started.elapsed().as_millis() as u64;
    let (result_commit, result_bundle_chunks, bundle) = match finished.result {
        Some(r) => {
            let count = perry_protocol::executor::chunk_count(r.bundle.len());
            (Some(r.commit), Some(count), r.bundle)
        }
        None => (None, None, Vec::new()),
    };
    ctx.tx.send(ExecutorToServer::ExecExit {
        id: req.id,
        code: finished.code,
        duration_ms,
        snapshot_applied: finished.snapshot_applied,
        result_bundle_chunks,
        result_commit,
        error: finished.error,
    });
    for (index, chunk) in split_chunks(&bundle).enumerate() {
        ctx.tx.send(ExecutorToServer::ResultChunk {
            id: req.id,
            index: index as u32,
            data: STANDARD.encode(chunk),
        });
    }
    drop(guard);
}

async fn job(
    ctx: &JobCtx,
    req: &StartReq,
    turn: Turn,
    mut chunks: mpsc::UnboundedReceiver<BundleChunk>,
    mut cancel: watch::Receiver<bool>,
    guard: &mut Option<OwnedMutexGuard<()>>,
) -> Finished {
    if !is_object_id(&req.snapshot) {
        return Finished::failed("invalid_snapshot");
    }
    // Check and decode the forced files first, so a bad request changes nothing.
    let mut forced = Vec::with_capacity(req.forced_files.len());
    let mut total = 0usize;
    for file in &req.forced_files {
        if !forced_path_is_valid(&file.path) {
            return Finished::failed(format!("invalid_forced_file: bad path {:?}", file.path));
        }
        let Ok(data) = STANDARD.decode(&file.data_base64) else {
            return Finished::failed(format!("invalid_forced_file: bad data for {}", file.path));
        };
        total += data.len();
        if total > MAX_FORCED_FILES_BYTES {
            return Finished::failed("invalid_forced_file: the files are too large");
        }
        forced.push((file.path.clone(), data));
    }

    // Receive the bundle.
    let mut bundle: Option<TempFile> = None;
    if req.bundle_chunks > 0 {
        if let Err(e) = tokio::fs::create_dir_all(&ctx.tmp_dir).await {
            return Finished::failed(format!("bundle_failed: {e}"));
        }
        let path = ctx
            .tmp_dir
            .join(format!("{}-{}.bundle", std::process::id(), req.id));
        let mut file = match tokio::fs::File::create(&path).await {
            Ok(f) => f,
            Err(e) => return Finished::failed(format!("bundle_failed: {e}")),
        };
        bundle = Some(TempFile(path));
        let mut next = 0u32;
        while next < req.bundle_chunks {
            tokio::select! {
                () = cancelled(&mut cancel) => return Finished::failed("cancelled"),
                item = chunks.recv() => match item {
                    Some((index, data)) if index == next && data.len() <= CHUNK_SIZE => {
                        if let Err(e) = file.write_all(&data).await {
                            return Finished::failed(format!("bundle_failed: {e}"));
                        }
                        next += 1;
                    }
                    Some(_) => return Finished::failed("bundle_incomplete: a chunk is out of order"),
                    None => return Finished::failed("bundle_incomplete"),
                },
            }
        }
        if let Err(e) = file.flush().await {
            return Finished::failed(format!("bundle_failed: {e}"));
        }
    }

    // One exec at a time in a checkout, in the order of arrival.
    let held = tokio::select! {
        () = cancelled(&mut cancel) => return Finished::failed("cancelled"),
        held = turn.wait() => held,
    };
    *guard = Some(held);

    let path = ctx.checkouts.path(req.workspace_id, req.session_id);
    let git = Git::new(&path);
    let mut fin = Finished::default();
    // A cancel stops the git commands too (they stop when their future is dropped).
    let applied = tokio::select! {
        r = apply(&git, bundle.as_ref(), &req.snapshot) => r,
        () = cancelled(&mut cancel) => Err("cancelled".to_owned()),
    };
    if let Err(e) = applied {
        return Finished::failed(e);
    }
    fin.snapshot_applied = true;
    ctx.checkouts.touch(req.workspace_id, req.session_id);
    drop(bundle);

    // Keep forced files out of the result of `sync_back`.
    let forced_paths: Vec<&str> = forced.iter().map(|(rel, _)| rel.as_str()).collect();
    if let Err(e) = git.exclude_paths(&forced_paths).await {
        fin.error = Some(format!("invalid_forced_file: {e}"));
        return fin;
    }
    for (rel, data) in &forced {
        let result = write_forced_file(&path, rel, data);
        if let Err(e) = result {
            fin.error = Some(match e {
                Error::InvalidForcedFile(m) => format!("invalid_forced_file: {m}"),
                other => format!("invalid_forced_file: {other}"),
            });
            return fin;
        }
    }

    let Some(command) = &req.command else {
        return fin;
    };
    let timeout_s = match req.timeout_s {
        0 => DEFAULT_TIMEOUT_SECS,
        n => n.min(MAX_TIMEOUT_SECS),
    };
    let cache_dir = ctx.cache_root.join(req.workspace_id.to_string());
    if let Err(e) = tokio::fs::create_dir_all(&cache_dir).await {
        fin.error = Some(format!(
            "spawn_failed: cannot make the cache directory: {e}"
        ));
        return fin;
    }
    let (otx, mut orx) = mpsc::channel(64);
    let out_tx = ctx.tx.clone();
    let id = req.id;
    let forward = tokio::spawn(async move {
        while let Some((seq, data)) = orx.recv().await {
            out_tx.send(ExecutorToServer::ExecOutput {
                id,
                seq,
                data: STANDARD.encode(&data),
            });
        }
    });
    let outcome = run_command(
        &ctx.shell,
        &path,
        command,
        &crate::exec::ChildEnv::new(&req.env, &cache_dir),
        Duration::from_secs(u64::from(timeout_s)),
        cancel.clone(),
        otx,
    )
    .await;
    // Send the last output before `exec_exit`. A leftover process can keep the sender alive.
    if tokio::time::timeout(Duration::from_secs(2), forward)
        .await
        .is_err()
    {
        tracing::warn!("exec {id}: output did not end");
    }

    match outcome {
        Outcome::Exited(code) => {
            fin.code = code;
            if req.sync_back {
                let back = tokio::select! {
                    r = git.sync_back(&req.snapshot) => Some(r),
                    () = cancelled(&mut cancel) => None,
                };
                match back {
                    Some(Ok(result)) => fin.result = result,
                    Some(Err(e)) => fin.error = Some(format!("sync_back_failed: {e}")),
                    None => fin.error = Some("cancelled".into()),
                }
            }
        }
        Outcome::Timeout => fin.error = Some("timeout".into()),
        Outcome::Cancelled => fin.error = Some("cancelled".into()),
        Outcome::SpawnFailed(m) => fin.error = Some(format!("spawn_failed: {m}")),
    }
    ctx.checkouts.touch(req.workspace_id, req.session_id);
    fin
}

/// Make the repository, fetch the bundle and check out the snapshot.
async fn apply(git: &Git, bundle: Option<&TempFile>, snapshot: &str) -> Result<(), String> {
    git.ensure_repo()
        .await
        .map_err(|e| format!("checkout_failed: {e}"))?;
    if let Some(bundle) = bundle {
        git.fetch_bundle(&bundle.0, snapshot)
            .await
            .map_err(|e| format!("bundle_failed: {e}"))?;
    }
    git.checkout_snapshot(snapshot).await.map_err(|e| match e {
        Error::Bundle(m) => format!("bundle_failed: {m}"),
        other => format!("checkout_failed: {other}"),
    })
}
