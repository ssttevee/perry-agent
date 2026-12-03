//! Tests with the fake pi (`examples/fake_pi.rs`). No network, no LLM key.

use std::path::PathBuf;
use std::time::Duration;

use perry_runner::commands::{self, Behavior};
use perry_runner::{
    Error, PiBackend, SESSION_STOPPED_EVENT, SeqEvent, SessionConfig, SessionSupervisor,
    SupervisorConfig,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

fn fake_pi() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // The example is in target/debug/examples. The test program is in target/debug/deps, or
    // deeper in target/debug/build with the build layout of newer cargo versions.
    let name = format!("fake_pi{}", std::env::consts::EXE_SUFFIX);
    let path = exe
        .ancestors()
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.exists())
        .unwrap_or_else(|| exe.with_file_name("examples").join(&name));
    assert!(path.exists(), "build the fake pi first: {}", path.display());
    path
}

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("sessions")).unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        Self { dir }
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("start.log")
    }

    fn config(&self) -> SessionConfig {
        let mut config = SessionConfig {
            cwd: self.dir.path().join("work"),
            session_dir: self.dir.path().join("sessions"),
            model: Some("fake-model".into()),
            ..SessionConfig::default()
        };
        config
            .env
            .insert("FAKE_PI_LOG".into(), self.log().display().to_string());
        config.env.insert("FAKE_PI_MARK".into(), "marked".into());
        config
    }

    fn starts(&self) -> Vec<Value> {
        std::fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn supervisor(cfg: SupervisorConfig) -> SessionSupervisor<PiBackend> {
    SessionSupervisor::new(PiBackend::new(fake_pi()), cfg)
}

fn cfg() -> SupervisorConfig {
    SupervisorConfig {
        idle_timeout: Duration::from_secs(3600),
        idle_check_interval: Duration::from_millis(25),
        buffer_capacity: 1000,
        stop_grace: Duration::from_secs(2),
        ..SupervisorConfig::default()
    }
}

fn kind(e: &SeqEvent) -> &str {
    e.event["type"].as_str().unwrap_or_default()
}

async fn next_matching(
    rx: &mut Receiver<SeqEvent>,
    mut pred: impl FnMut(&SeqEvent) -> bool,
) -> SeqEvent {
    let fut = async {
        loop {
            let e = rx.recv().await.expect("event stream closed");
            if pred(&e) {
                return e;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .expect("timeout while waiting for an event")
}

async fn wait_for_type(rx: &mut Receiver<SeqEvent>, ty: &str) -> SeqEvent {
    next_matching(rx, |e| kind(e) == ty).await
}

#[tokio::test]
async fn start_uses_config_and_learns_session_file() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();

    let starts = fx.starts();
    assert_eq!(starts.len(), 1);
    let args: Vec<&str> = starts[0]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(&args[..2], ["--mode", "rpc"]);
    assert!(args.contains(&"--approve"));
    assert!(args.windows(2).any(|w| w == ["--model", "fake-model"]));
    assert!(!args.contains(&"--session"));
    // cwd and env reach the process.
    assert!(starts[0]["cwd"].as_str().unwrap().ends_with("work"));
    assert_eq!(starts[0]["mark"], "marked");

    let status = sup.status("s1").await.unwrap();
    assert!(status.running);
    assert!(!status.busy);
    let file = status.session_file.expect("session file is known");
    assert!(file.exists());

    // get_state through the API.
    let resp = sup.send("s1", commands::get_state()).await.unwrap();
    assert_eq!(resp["success"], true);
    assert_eq!(resp["command"], "get_state");
    assert!(resp["id"].as_str().unwrap().starts_with("perry-"));
    sup.shutdown().await;
}

#[tokio::test]
async fn duplicate_and_unknown_sessions_fail() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    assert!(matches!(
        sup.create_session("s1", fx.config()).await,
        Err(Error::SessionExists(_))
    ));
    assert!(matches!(
        sup.send("nope", commands::get_state()).await,
        Err(Error::UnknownSession(_))
    ));
    sup.shutdown().await;
}

#[tokio::test]
async fn failed_start_does_not_register_the_session() {
    let fx = Fixture::new();
    let sup = SessionSupervisor::new(PiBackend::new("/nonexistent/pi"), cfg());
    assert!(matches!(
        sup.create_session("s1", fx.config()).await,
        Err(Error::Spawn(_))
    ));
    assert!(sup.session_ids().is_empty());
}

#[tokio::test]
async fn prompt_events_have_increasing_seq() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();

    let resp = sup
        .send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    assert_eq!(resp["data"]["disposition"], "started");
    let last = wait_for_type(&mut rx, "agent_settled").await;

    let all = sup.events_since("s1", 0).unwrap();
    assert_eq!(all.last().unwrap().seq, last.seq);
    let seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=last.seq).collect::<Vec<_>>());
    let kinds: Vec<&str> = all.iter().map(kind).collect();
    assert_eq!(kinds.first(), Some(&"agent_start"));
    assert_eq!(kinds.iter().filter(|k| **k == "message_update").count(), 3);
    assert_eq!(kinds.last(), Some(&"agent_settled"));
    // The payload stays raw JSON.
    assert_eq!(all[2].event["assistantMessageEvent"]["type"], "text_delta");
    let status = sup.status("s1").await.unwrap();
    assert!(!status.busy);
    assert_eq!(status.last_seq, last.seq);
    sup.shutdown().await;
}

#[tokio::test]
async fn strict_lf_framing_keeps_unicode_separators() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("unicode", None))
        .await
        .unwrap();
    let e = next_matching(&mut rx, |e| kind(e) == "message_update").await;
    assert_eq!(
        e.event["assistantMessageEvent"]["delta"],
        "a\u{2028}b\u{2029}c"
    );
    sup.shutdown().await;
}

#[tokio::test]
async fn replay_and_gap_detection() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        buffer_capacity: 4,
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    let last = wait_for_type(&mut rx, "agent_settled").await;
    assert_eq!(last.seq, 7);

    // The buffer holds seq 4..=7.
    let tail = sup.events_since("s1", 5).unwrap();
    assert_eq!(tail.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![6, 7]);
    assert!(sup.events_since("s1", 7).unwrap().is_empty());
    assert_eq!(
        sup.events_since("s1", 3).unwrap().len(),
        4,
        "since 3 needs seq 4, which is still buffered"
    );
    match sup.events_since("s1", 2) {
        Err(Error::Gap(gap)) => {
            assert_eq!(gap.requested, 2);
            assert_eq!(gap.oldest, 4);
            assert_eq!(gap.last, 7);
        }
        other => panic!("expected a gap, got {other:?}"),
    }
    assert!(matches!(sup.events_since("s1", 0), Err(Error::Gap(_))));
    assert!(matches!(sup.subscribe_since("s1", 0), Err(Error::Gap(_))));
    // A client that is ahead of the runner also needs a reload.
    assert!(matches!(sup.events_since("s1", 99), Err(Error::Gap(_))));
    sup.shutdown().await;
}

#[tokio::test]
async fn subscribe_since_has_no_hole() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    // Wait for the 2nd event, then resume from seq 1.
    next_matching(&mut rx, |e| e.seq == 2).await;
    let (replay, mut live) = sup.subscribe_since("s1", 1).unwrap();
    let mut seqs: Vec<u64> = replay.iter().map(|e| e.seq).collect();
    let newest_replayed = seqs.last().copied().unwrap();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), live.recv())
            .await
            .unwrap()
            .unwrap();
        if e.seq <= newest_replayed {
            continue;
        }
        seqs.push(e.seq);
        if kind(&e) == "agent_settled" {
            break;
        }
    }
    assert_eq!(seqs, (2..=7).collect::<Vec<_>>());
    sup.shutdown().await;
}

#[tokio::test]
async fn ui_request_round_trip() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("ui", None)).await.unwrap();

    let req = wait_for_type(&mut rx, "extension_ui_request").await;
    assert_eq!(req.event["method"], "confirm");
    let request_id = req.event["id"].as_str().unwrap().to_owned();
    let status = sup.status("s1").await.unwrap();
    assert!(status.waiting_ui);
    assert_eq!(sup.pending_ui_requests("s1").unwrap().len(), 1);

    sup.ui_response("s1", commands::ui_confirmed(&request_id, true))
        .await
        .unwrap();
    // The first answer wins.
    assert!(matches!(
        sup.ui_response("s1", commands::ui_confirmed(&request_id, false))
            .await,
        Err(Error::UiRequestNotPending(_))
    ));
    let update = wait_for_type(&mut rx, "message_update").await;
    assert_eq!(
        update.event["assistantMessageEvent"]["delta"],
        "confirmed:true"
    );
    wait_for_type(&mut rx, "agent_settled").await;
    let status = sup.status("s1").await.unwrap();
    assert!(!status.waiting_ui);
    assert!(sup.pending_ui_requests("s1").unwrap().is_empty());
    sup.shutdown().await;
}

#[tokio::test]
async fn notify_is_forwarded_but_is_not_a_pending_dialog() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    let e = wait_for_type(&mut rx, "extension_ui_request").await;
    assert_eq!(e.event["method"], "notify");
    assert!(sup.pending_ui_requests("s1").unwrap().is_empty());
    wait_for_type(&mut rx, "agent_settled").await;
    sup.shutdown().await;
}

#[tokio::test]
async fn abort_ends_a_long_run() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("long", None))
        .await
        .unwrap();
    wait_for_type(&mut rx, "agent_start").await;
    assert!(sup.status("s1").await.unwrap().busy);

    // A second prompt queues. The behavior flag reaches pi.
    let queued = sup
        .send("s1", commands::prompt("more", Some(Behavior::FollowUp)))
        .await
        .unwrap();
    assert_eq!(queued["data"]["disposition"], "queued");

    let resp = sup.send("s1", commands::abort()).await.unwrap();
    assert_eq!(resp["success"], true);
    let end = wait_for_type(&mut rx, "agent_end").await;
    assert_eq!(end.event["stopReason"], "aborted");
    wait_for_type(&mut rx, "agent_settled").await;
    assert!(!sup.status("s1").await.unwrap().busy);
    sup.shutdown().await;
}

#[tokio::test]
async fn idle_stop_and_restart_resume_the_same_session_file() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        idle_timeout: Duration::from_millis(300),
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    let file = sup.status("s1").await.unwrap().session_file.unwrap();

    let stopped = wait_for_type(&mut rx, SESSION_STOPPED_EVENT).await;
    assert_eq!(stopped.event["reason"], "idle");
    let status = sup.status("s1").await.unwrap();
    assert!(!status.running);
    let seq_before = status.last_seq;

    // The next prompt starts a new process with `--session <file>`.
    sup.send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    let starts = fx.starts();
    assert_eq!(starts.len(), 2);
    let args: Vec<&str> = starts[1]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(
        args.windows(2)
            .any(|w| w == ["--session", file.to_str().unwrap()]),
        "args: {args:?}"
    );
    assert_eq!(starts[1]["sessionFile"], file.to_str().unwrap());
    // The sequence continues after the restart.
    wait_for_type(&mut rx, "agent_settled").await;
    assert!(sup.status("s1").await.unwrap().last_seq > seq_before);
    sup.shutdown().await;
}

#[tokio::test]
async fn busy_session_is_not_stopped_when_idle() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        idle_timeout: Duration::from_millis(150),
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    sup.send("s1", commands::prompt("long", None))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let status = sup.status("s1").await.unwrap();
    assert!(status.running && status.busy);
    sup.send("s1", commands::abort()).await.unwrap();
    sup.shutdown().await;
}

#[tokio::test]
async fn hard_idle_limit_stops_a_busy_session_without_events() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        hard_idle_timeout: Some(Duration::from_millis(300)),
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    // "long" sends agent_start and then nothing: it never settles.
    sup.send("s1", commands::prompt("long", None))
        .await
        .unwrap();
    let stopped = wait_for_type(&mut rx, SESSION_STOPPED_EVENT).await;
    assert_eq!(stopped.event["reason"], "idle");
    assert!(!sup.status("s1").await.unwrap().running);
    sup.shutdown().await;
}

#[tokio::test]
async fn hard_idle_limit_does_not_stop_a_session_that_waits_for_a_dialog() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        hard_idle_timeout: Some(Duration::from_millis(200)),
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("ui", None)).await.unwrap();
    wait_for_type(&mut rx, "extension_ui_request").await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(sup.status("s1").await.unwrap().running);
    sup.shutdown().await;
}

#[tokio::test]
async fn status_has_the_pi_session_id() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let status = sup.status("s1").await.unwrap();
    assert_eq!(status.pi_session_id.as_deref(), Some("fake"));
    sup.shutdown().await;
}

#[tokio::test]
async fn waiting_ui_blocks_idle_stop() {
    let fx = Fixture::new();
    let sup = supervisor(SupervisorConfig {
        idle_timeout: Duration::from_millis(150),
        ..cfg()
    });
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("ui", None)).await.unwrap();
    wait_for_type(&mut rx, "extension_ui_request").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(sup.status("s1").await.unwrap().running);
    sup.shutdown().await;
}

#[tokio::test]
async fn abort_on_a_stopped_session_does_not_restart_it() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    sup.stop_session("s1").await.unwrap();
    assert!(matches!(
        sup.send("s1", commands::abort()).await,
        Err(Error::NotRunning(_))
    ));
    assert_eq!(fx.starts().len(), 1);
    assert!(matches!(
        sup.ui_response("s1", commands::ui_cancelled("x")).await,
        Err(Error::NotRunning(_))
    ));
    sup.shutdown().await;
}

#[tokio::test]
async fn process_exit_fails_the_command_and_the_next_prompt_restarts() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    // The fake answers the prompt and then exits, so this call can succeed or fail.
    let _ = sup.send("s1", commands::prompt("exit", None)).await;
    let stopped = wait_for_type(&mut rx, SESSION_STOPPED_EVENT).await;
    assert_eq!(stopped.event["reason"], "exited");
    assert!(!sup.status("s1").await.unwrap().running);

    let resp = sup
        .send("s1", commands::prompt("hello", None))
        .await
        .unwrap();
    assert_eq!(resp["success"], true);
    assert_eq!(fx.starts().len(), 2);
    sup.shutdown().await;
}

#[tokio::test]
async fn concurrent_commands_get_their_own_responses() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut tasks = Vec::new();
    for i in 0..20 {
        let sup = sup.clone();
        tasks.push(tokio::spawn(async move {
            let mut cmd = commands::get_state();
            cmd["id"] = json!(format!("c-{i}"));
            let resp = sup.send("s1", cmd).await.unwrap();
            assert_eq!(resp["id"], format!("c-{i}"));
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    sup.shutdown().await;
}

#[tokio::test]
async fn invalid_commands_are_rejected() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    assert!(matches!(
        sup.send("s1", json!("nope")).await,
        Err(Error::InvalidCommand(_))
    ));
    assert!(matches!(
        sup.send("s1", json!({"message": "no type"})).await,
        Err(Error::InvalidCommand(_))
    ));
    // pi answers an unknown command with success=false. It is not an Err.
    let resp = sup.send("s1", json!({"type": "bogus"})).await.unwrap();
    assert_eq!(resp["success"], false);
    sup.shutdown().await;
}

#[tokio::test]
async fn shutdown_escalates_to_sigterm_when_pi_ignores_stdin_close() {
    let fx = Fixture::new();
    let mut config = fx.config();
    config.env.insert("FAKE_PI_IGNORE_EOF".into(), "1".into());
    let sup = supervisor(SupervisorConfig {
        stop_grace: Duration::from_millis(300),
        ..cfg()
    });
    sup.create_session("s1", config).await.unwrap();
    let started = std::time::Instant::now();
    sup.stop_session("s1").await.unwrap();
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(250), "too fast: {took:?}");
    assert!(took < Duration::from_secs(5), "too slow: {took:?}");
    let status = sup.status("s1").await.unwrap();
    assert!(!status.running);
    let events = sup.events_since("s1", 0).unwrap();
    assert_eq!(events.last().unwrap().event["reason"], "requested");
}

#[tokio::test]
async fn orderly_stop_is_fast_when_pi_exits_on_stdin_close() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let started = std::time::Instant::now();
    sup.remove_session("s1").await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(sup.session_ids().is_empty());
}

/// Live test with the real pi. Run with `PERRY_PI_BIN=<path to pi>` and
/// `cargo test -p perry-runner -- --ignored`. It sends no prompt, so it needs no LLM key.
#[tokio::test]
#[ignore = "needs PERRY_PI_BIN"]
async fn live_pi_get_state() {
    let bin = std::env::var("PERRY_PI_BIN").expect("set PERRY_PI_BIN");
    let dir = TempDir::new().unwrap();
    let agent_dir = dir.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let mut config = SessionConfig {
        cwd: dir.path().to_path_buf(),
        session_dir: dir.path().join("sessions"),
        ..SessionConfig::default()
    };
    config.env.insert(
        "PI_CODING_AGENT_DIR".into(),
        agent_dir.display().to_string(),
    );
    let sup = SessionSupervisor::new(
        PiBackend::new(bin),
        SupervisorConfig {
            stop_grace: Duration::from_secs(10),
            ..SupervisorConfig::default()
        },
    );
    sup.create_session("live", config).await.unwrap();
    let resp = sup.send("live", commands::get_state()).await.unwrap();
    assert_eq!(resp["success"], true, "{resp}");
    sup.shutdown().await;
}

/// Live test with the real pi (WI-112). It needs `PERRY_PI_BIN`, and it needs an LLM key and a
/// model in the pi agent directory of the environment (`PI_CODING_AGENT_DIR` or `~/.pi/agent`).
/// pi stops while a tool call runs. A new pi resumes the session file. The test checks that the
/// model API accepts the history that has a tool call and no tool result.
///
/// Run: `PERRY_PI_BIN=<path to pi> cargo test -p perry-runner --test supervisor -- --ignored live_pi_resume`
#[tokio::test]
#[ignore = "needs PERRY_PI_BIN and an LLM key"]
async fn live_pi_resume_after_a_stop_in_a_tool_call() {
    let bin = std::env::var("PERRY_PI_BIN").expect("set PERRY_PI_BIN");
    let dir = TempDir::new().unwrap();
    let mut config = SessionConfig {
        cwd: dir.path().to_path_buf(),
        session_dir: dir.path().join("sessions"),
        ..SessionConfig::default()
    };
    if let Some(model) = std::env::var_os("PERRY_PI_MODEL") {
        config.model = Some(model.to_string_lossy().into_owned());
    }
    let live_cfg = SupervisorConfig {
        stop_grace: Duration::from_secs(2),
        ..SupervisorConfig::default()
    };
    let first = SessionSupervisor::new(PiBackend::new(&bin), live_cfg.clone());
    first.create_session("live", config.clone()).await.unwrap();
    let file = first
        .status("live")
        .await
        .unwrap()
        .session_file
        .expect("session file");
    let mut rx = first.subscribe("live").unwrap();
    let prompt = "Run the shell command `sleep 300` with the bash tool, and wait for it.";
    first
        .send("live", commands::prompt(prompt, None))
        .await
        .unwrap();
    wait_for_type(&mut rx, "tool_execution_start").await;
    // The stop in the middle of the tool call.
    first.shutdown().await;
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("toolCall"),
        "the file must have the tool call"
    );
    assert!(
        !text.contains("\"role\":\"toolResult\""),
        "the file must have no tool result"
    );

    // A new process resumes the file and gets the continue prompt.
    let second = SessionSupervisor::new(PiBackend::new(&bin), live_cfg);
    config.session_file = Some(file);
    second.create_session("live", config).await.unwrap();
    let mut rx = second.subscribe("live").unwrap();
    second
        .send(
            "live",
            commands::prompt(
                "[Perry] Your last turn stopped because the workspace container restarted. \
                 The last tool call may not have finished. Say only: continued.",
                None,
            ),
        )
        .await
        .unwrap();
    let settled = wait_for_type(&mut rx, "agent_settled").await;
    let text = settled.event.to_string();
    assert!(!text.contains("\"stopReason\":\"error\""), "{text}");
    second.shutdown().await;
}

#[tokio::test]
async fn expired_dialog_does_not_accept_an_answer_and_does_not_block_idle() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    sup.send("s1", commands::prompt("uitimeout", None))
        .await
        .unwrap();
    wait_for_type(&mut rx, "extension_ui_request").await;
    assert!(sup.status("s1").await.unwrap().waiting_ui);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!sup.status("s1").await.unwrap().waiting_ui);
    assert!(sup.pending_ui_requests("s1").unwrap().is_empty());
    assert!(matches!(
        sup.ui_response("s1", commands::ui_confirmed("ui-timeout", true))
            .await,
        Err(Error::UiRequestNotPending(_))
    ));
    sup.send("s1", commands::abort()).await.unwrap();
    sup.shutdown().await;
}

#[tokio::test]
async fn remove_session_races_with_send_without_leaking_a_process() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    sup.stop_session("s1").await.unwrap();
    let sender = {
        let sup = sup.clone();
        tokio::spawn(async move { sup.send("s1", commands::prompt("hello", None)).await })
    };
    let remover = {
        let sup = sup.clone();
        tokio::spawn(async move { sup.remove_session("s1").await })
    };
    let _ = sender.await.unwrap();
    let _ = remover.await.unwrap();
    // The session is gone. A send cannot bring it back.
    assert!(matches!(
        sup.send("s1", commands::prompt("again", None)).await,
        Err(Error::UnknownSession(_))
    ));
    assert!(sup.session_ids().is_empty());
}

fn queue_of(steering: &[&str], follow_up: &[&str]) -> perry_protocol::QueuedPrompts {
    perry_protocol::QueuedPrompts {
        steering: steering.iter().map(|s| s.to_string()).collect(),
        follow_up: follow_up.iter().map(|s| s.to_string()).collect(),
    }
}

#[tokio::test]
async fn the_pi_queue_is_kept_with_its_seq_and_clears_with_the_process() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("s1", fx.config()).await.unwrap();
    let mut rx = sup.subscribe("s1").unwrap();
    // No queue at the start.
    let (_, _, queue) = sup.watermark_with_queue("s1").unwrap();
    assert!(queue.is_empty());

    sup.send("s1", commands::prompt("ui", None)).await.unwrap();
    let req = wait_for_type(&mut rx, "extension_ui_request").await;
    let request_id = req.event["id"].as_str().unwrap().to_owned();

    // Enqueue: the snapshot is the complete queue, at the `seq` of its event.
    sup.send("s1", commands::prompt("a", Some(Behavior::FollowUp)))
        .await
        .unwrap();
    sup.send("s1", commands::prompt("b", Some(Behavior::Steer)))
        .await
        .unwrap();
    sup.send("s1", commands::prompt("c", Some(Behavior::FollowUp)))
        .await
        .unwrap();
    let last = next_matching(&mut rx, |e| {
        kind(e) == "queue_update" && e.event["followUp"] == json!(["a", "c"])
    })
    .await;
    let (_, seq, queue) = sup.watermark_with_queue("s1").unwrap();
    assert_eq!(seq, last.seq);
    assert_eq!(queue, queue_of(&["b"], &["a", "c"]));
    // The event stays in the buffer, so a resync replays it.
    assert!(
        sup.events_since("s1", last.seq - 1)
            .unwrap()
            .iter()
            .any(|e| e.seq == last.seq)
    );

    // Delivery: the queue gets shorter.
    sup.ui_response("s1", commands::ui_confirmed(&request_id, true))
        .await
        .unwrap();
    wait_for_type(&mut rx, "agent_settled").await;
    let (_, _, queue) = sup.watermark_with_queue("s1").unwrap();
    assert_eq!(queue, queue_of(&[], &["a", "c"]));

    // Abort clears it.
    sup.send("s1", commands::prompt("long", None))
        .await
        .unwrap();
    wait_for_type(&mut rx, "agent_start").await;
    sup.send("s1", commands::abort()).await.unwrap();
    wait_for_type(&mut rx, "agent_settled").await;
    let (_, _, queue) = sup.watermark_with_queue("s1").unwrap();
    assert!(queue.is_empty());

    // A process that stops takes its queue with it.
    sup.send("s1", commands::prompt("long", None))
        .await
        .unwrap();
    wait_for_type(&mut rx, "agent_start").await;
    sup.send("s1", commands::prompt("x", Some(Behavior::FollowUp)))
        .await
        .unwrap();
    next_matching(&mut rx, |e| {
        kind(e) == "queue_update" && e.event["followUp"] == json!(["x"])
    })
    .await;
    assert_eq!(
        sup.watermark_with_queue("s1").unwrap().2,
        queue_of(&[], &["x"])
    );
    sup.stop_session("s1").await.unwrap();
    wait_for_type(&mut rx, SESSION_STOPPED_EVENT).await;
    assert!(sup.watermark_with_queue("s1").unwrap().2.is_empty());
    sup.shutdown().await;
}

/// Make a session that is busy and has a steering and a follow-up prompt in its queue.
async fn busy_session_with_queue(sup: &SessionSupervisor<PiBackend>, fx: &Fixture) -> PathBuf {
    sup.create_session("q1", fx.config()).await.unwrap();
    let file = sup
        .status("q1")
        .await
        .unwrap()
        .session_file
        .expect("session file");
    let mut rx = sup.subscribe("q1").unwrap();
    sup.send("q1", commands::prompt("long", None))
        .await
        .unwrap();
    sup.send("q1", commands::prompt("s", Some(Behavior::Steer)))
        .await
        .unwrap();
    sup.send("q1", commands::prompt("more", Some(Behavior::FollowUp)))
        .await
        .unwrap();
    next_matching(&mut rx, |e| {
        kind(e) == "queue_update" && e.event["followUp"] == json!(["more"])
    })
    .await;
    file
}

#[tokio::test]
async fn the_queue_stays_in_a_file_and_goes_after_the_continue_prompt() {
    let fx = Fixture::new();
    let first = supervisor(cfg());
    let file = busy_session_with_queue(&first, &fx).await;
    let queue_file = perry_runner::queue_file_path(&file);
    let saved: Value = serde_json::from_slice(&std::fs::read(&queue_file).unwrap()).unwrap();
    assert_eq!(saved["steering"], json!(["s"]));
    assert_eq!(saved["follow_up"], json!(["more"]));
    // The daemon stops. The file stays.
    first.shutdown().await;
    assert!(queue_file.exists());

    // A new daemon starts the session from the same file. The queue is not in pi yet.
    let second = supervisor(cfg());
    let mut config = fx.config();
    config.session_file = Some(file.clone());
    second.create_session("q1", config).await.unwrap();
    let mut rx = second.subscribe("q1").unwrap();
    let (_, _, queue) = second.watermark_with_queue("q1").unwrap();
    assert!(queue.is_empty());
    // The first prompt that pi accepts is the continue prompt. The saved prompts follow it.
    second
        .send("q1", commands::prompt("long", None))
        .await
        .unwrap();
    let update = next_matching(&mut rx, |e| {
        kind(e) == "queue_update" && e.event["followUp"] == json!(["more"])
    })
    .await;
    assert_eq!(update.event["steering"], json!(["s"]));
    // The file has the live queue again. An abort clears the queue and the file.
    second.send("q1", commands::abort()).await.unwrap();
    wait_for_type(&mut rx, "agent_settled").await;
    assert!(!queue_file.exists());
    second.shutdown().await;
}

#[tokio::test]
async fn a_damaged_or_empty_queue_file_gives_no_queue() {
    let fx = Fixture::new();
    let first = supervisor(cfg());
    let file = busy_session_with_queue(&first, &fx).await;
    first.shutdown().await;
    let queue_file = perry_runner::queue_file_path(&file);
    for content in ["{ not json", "{\"steering\":[],\"follow_up\":[]}", ""] {
        std::fs::write(&queue_file, content).unwrap();
        let sup = supervisor(cfg());
        let mut config = fx.config();
        config.session_file = Some(file.clone());
        sup.create_session("q1", config).await.unwrap();
        let mut rx = sup.subscribe("q1").unwrap();
        sup.send("q1", commands::prompt("long", None))
            .await
            .unwrap();
        wait_for_type(&mut rx, "agent_start").await;
        assert!(sup.watermark_with_queue("q1").unwrap().2.is_empty());
        sup.remove_session("q1").await.unwrap();
        sup.shutdown().await;
    }
}

#[tokio::test]
async fn removing_a_session_removes_its_queue_file() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    let file = busy_session_with_queue(&sup, &fx).await;
    let queue_file = perry_runner::queue_file_path(&file);
    assert!(queue_file.exists());
    sup.remove_session("q1").await.unwrap();
    assert!(!queue_file.exists());
    sup.shutdown().await;
}

#[tokio::test]
async fn an_idle_process_restarts_before_the_next_command_when_the_config_changed() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("c1", fx.config()).await.unwrap();
    assert_eq!(fx.starts().len(), 1);
    // No change: the process stays.
    sup.send("c1", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 1);
    // A change marks the session. Nothing restarts until a command needs the process.
    sup.config_changed();
    assert_eq!(fx.starts().len(), 1);
    sup.send("c1", commands::get_state()).await.unwrap();
    let starts = fx.starts();
    assert_eq!(starts.len(), 2);
    // The new process resumes the same session file.
    let file = sup.status("c1").await.unwrap().session_file.unwrap();
    assert_eq!(starts[1]["sessionFile"], file.to_str().unwrap());
    // The mark is gone after the restart.
    sup.send("c1", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 2);
    sup.shutdown().await;
}

#[tokio::test]
async fn a_config_change_during_the_start_keeps_the_new_process_stale() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock, Weak};

    let fx = Fixture::new();
    let sup = Arc::new(supervisor(cfg()));
    // The hook runs at each start. At the second start it sends a config change, as a push
    // that arrives while pi starts and reads the old files.
    let target: Arc<OnceLock<Weak<SessionSupervisor<PiBackend>>>> = Arc::new(OnceLock::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let mut config = fx.config();
    {
        let target = target.clone();
        let calls = calls.clone();
        config.args_hook = Some(perry_runner::backend::ArgsHook(Arc::new(move |_cwd| {
            if calls.fetch_add(1, Ordering::SeqCst) == 1
                && let Some(sup) = target.get().and_then(Weak::upgrade)
            {
                sup.config_changed();
            }
            Box::pin(async { Ok(Vec::new()) })
        })));
    }
    target.set(Arc::downgrade(&sup)).unwrap();
    sup.create_session("c3", config).await.unwrap();
    assert_eq!(fx.starts().len(), 1);
    // The first change restarts the process. The change during that start keeps it stale.
    sup.config_changed();
    sup.send("c3", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 2);
    // So the next command restarts it one more time, and then it is fresh.
    sup.send("c3", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 3);
    sup.send("c3", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 3);
    sup.shutdown().await;
}

#[tokio::test]
async fn a_busy_process_is_not_cut_for_a_config_change() {
    let fx = Fixture::new();
    let sup = supervisor(cfg());
    sup.create_session("c2", fx.config()).await.unwrap();
    sup.send("c2", commands::prompt("long", None))
        .await
        .unwrap();
    for _ in 0..200 {
        if sup.status("c2").await.unwrap().busy {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(sup.status("c2").await.unwrap().busy);
    sup.config_changed();
    // A command during the turn does not restart the process.
    sup.send("c2", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 1);
    assert!(sup.status("c2").await.unwrap().busy);
    sup.send("c2", commands::abort()).await.unwrap();
    for _ in 0..200 {
        if !sup.status("c2").await.unwrap().busy {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!sup.status("c2").await.unwrap().busy);
    // The session stays marked: the first command after the turn restarts the process.
    sup.send("c2", commands::get_state()).await.unwrap();
    assert_eq!(fx.starts().len(), 2);
    sup.shutdown().await;
}
