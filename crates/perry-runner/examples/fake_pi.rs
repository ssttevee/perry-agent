//! A fake `pi --mode rpc` for tests. It speaks a small part of the RPC protocol.
//!
//! Commands: `prompt`, `abort`, `get_state`. Prompt messages with a special meaning:
//!
//! - `ui`: the run asks one `confirm` dialog and ends after the answer.
//! - `uitimeout`: like `ui`, but the dialog has `timeout: 100` and pi ignores later answers.
//! - `long`: the run lasts until `abort`.
//! - `unicode`: the run sends text with U+2028 inside.
//! - `bigevent`: the run sends one event with 20 MiB of text (more than a message of the runner
//!   link can be), and ends.
//! - `exit`: the process exits with code 3.
//! - `fail`: a short run that ends with the stop reason `error`.
//! - anything else: a short run (7 events).
//!
//! Parity commands: `get_commands`, `compact`, `get_session_stats` (only when `FAKE_PI_STATS`
//! is set; the value `null` gives a null context percent), `bash` (the command `hang` ends at `abort_bash`), `abort_bash`, `abort_retry`,
//! `clear_queue` and `export_html`.
//!
//! Model commands: `get_available_models`, `set_model` and `get_available_thinking_levels`.
//! The fake has three models: `fast/f1` (no reasoning), `deep/d1` (levels off, low, high) and
//! `deep/d2` (levels off, low, medium, high, max). `set_model` for `deep/broken` fails.
//!
//! Environment:
//!
//! - `FAKE_PI_MODELS_FAIL=1`: `get_available_models` fails.
//! - `FAKE_PI_MODELS_EXIT=1`: the process exits on `get_available_models`.
//! - `FAKE_PI_NEW_MODEL_FLAG=<file>`: the model `deep/new` is known only to a process that
//!   starts when the file exists. Each start makes the file. So the first process refuses
//!   `set_model` for `deep/new` with "Model not found", and a later process accepts it.
//!
//! Session flags: `--session <file>` resumes a file. `--session-id <id>` uses the file
//! `<session-dir>/*_<id>.jsonl`, or makes it. `--fork <file>` with `--session-id` copies the
//! file into the new session file. `--fork` with `--session` is an error (exit code 2).
//!
//! - `FAKE_PI_FORK`: `cancel` makes `fork` answer `cancelled: true`. Any other value is ignored.
//!   `fork {entryId}` (WI-064) needs the entry of a user message in the session file. It makes
//!   `<session-dir>/20260101T000000_fork-<pid>.jsonl` with the entries before that message,
//!   switches to it and answers `{text, cancelled: false}`. Another entry is an error, with
//!   the text of pi.
//! - `FAKE_PI_LOG`: append one JSON line with the start arguments to this file. The line has
//!   `env`: the values (or null) of the variables in the comma list `FAKE_PI_ENV_NAMES`.
//! - `FAKE_PI_REAL_ENTRIES=1`: `get_entries` returns the entries of the session file (all lines
//!   that are not the `session` header), after the entry `since` when it is given. An unknown
//!   `since` is an error, like in pi.
//! - `FAKE_PI_IGNORE_EOF=1`: keep running after stdin closes (only SIGTERM stops it).

use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

enum Input {
    Line(String),
    Eof,
}

enum Run {
    Short { left: u32 },
    Fail,
    Long,
    Ui,
}

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}").unwrap();
    out.flush().unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let session_dir = arg("--session-dir").unwrap_or_else(|| ".".into());
    let model = arg("--model");
    let fork = arg("--fork");
    let session_id = arg("--session-id");
    if fork.is_some() && arg("--session").is_some() {
        eprintln!("--fork cannot be combined with --session");
        std::process::exit(2);
    }
    let mut session_file = arg("--session")
        .unwrap_or_else(|| format!("{session_dir}/fake-{}.jsonl", std::process::id()));
    let no_session = args.iter().any(|a| a == "--no-session");
    if let Some(id) = session_id.as_deref().filter(|_| arg("--session").is_none()) {
        // Like pi: `--session-id` finds the file of that id, or makes it (a fork copies its
        // source into it).
        let suffix = format!("_{id}.jsonl");
        let found = std::fs::read_dir(&session_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().ends_with(&suffix));
        session_file = match (found, &fork) {
            (Some(path), _) => path.display().to_string(),
            (None, Some(source)) => {
                let target = format!("{session_dir}/20260101T000000_{id}.jsonl");
                std::fs::copy(source, &target).unwrap_or_else(|e| {
                    eprintln!("cannot fork {source}: {e}");
                    std::process::exit(2);
                });
                target
            }
            (None, None) => format!("{session_dir}/20260101T000000_{id}.jsonl"),
        };
    }
    if !no_session && !std::path::Path::new(&session_file).exists() {
        std::fs::write(&session_file, "").unwrap();
    }
    let knows_new_model = match std::env::var("FAKE_PI_NEW_MODEL_FLAG") {
        Ok(flag) => {
            let known = std::path::Path::new(&flag).exists();
            std::fs::write(&flag, "").unwrap();
            known
        }
        Err(_) => false,
    };
    let cwd = std::env::current_dir().unwrap().display().to_string();
    if let Ok(log) = std::env::var("FAKE_PI_LOG") {
        let env_log: serde_json::Map<String, Value> = std::env::var("FAKE_PI_ENV_NAMES")
            .unwrap_or_default()
            .split(',')
            .filter(|n| !n.is_empty())
            .map(|n| (n.to_owned(), json!(std::env::var(n).ok())))
            .collect();
        let line = json!({
            "args": args,
            "cwd": cwd,
            "mark": std::env::var("FAKE_PI_MARK").ok(),
            "agentDir": std::env::var("PI_CODING_AGENT_DIR").ok(),
            "perry": {
                "session": std::env::var("PERRY_SESSION_ID").ok(),
                "url": std::env::var("PERRY_DELEGATE_URL").ok(),
                "token": std::env::var("PERRY_DELEGATE_TOKEN").ok(),
                "depth": std::env::var("PERRY_DELEGATE_DEPTH").ok(),
                "kind": std::env::var("PERRY_SESSION_KIND").ok(),
                "parent": std::env::var("PERRY_PARENT_SESSION_ID").ok(),
            },
            "sessionFile": session_file,
            "env": env_log,
        });
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }
    let ignore_eof = std::env::var("FAKE_PI_IGNORE_EOF").is_ok();

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // Split on LF only.
        let mut stdin = std::io::stdin().lock();
        let mut buf = Vec::new();
        while let Ok(n) = stdin.read_until(b'\n', &mut buf) {
            if n == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
            buf.clear();
            if tx.send(Input::Line(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(Input::Eof);
    });

    let mut current_model: Option<String> = None;
    let mut run: Option<Run> = None;
    let mut current = String::new();
    let mut ui_id = String::new();
    let mut tick = 0u32;
    // The id of a `bash` command `hang`. It ends at `abort_bash`.
    let mut hanging_bash: Option<Value> = None;
    // The pi session id after a `fork` (pi makes a new id).
    let mut forked_id: Option<String> = None;
    // The pi queue: (steering, follow-up). Each change sends the complete `queue_update`.
    let mut queue: (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Input::Eof) => {
                if !ignore_eof {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(Run::Short { left }) = &mut run {
                    if *left == 0 {
                        finish(&mut run, "done", &current, &mut queue);
                    } else {
                        *left -= 1;
                        tick += 1;
                        emit(delta(&format!("token{tick}")));
                    }
                } else if matches!(run, Some(Run::Fail)) {
                    finish(&mut run, "error", &current, &mut queue);
                }
            }
            Ok(Input::Line(line)) => {
                let Ok(cmd) = serde_json::from_str::<Value>(&line) else {
                    emit(json!({"type":"response","command":"parse","success":false,
                        "error":"Failed to parse command"}));
                    continue;
                };
                let id = cmd.get("id").cloned();
                let reply = |command: &str, success: bool, data: Value| {
                    let mut r =
                        json!({"type":"response","command":command,"success":success,"data":data});
                    if let Some(id) = &id {
                        r["id"] = id.clone();
                    }
                    emit(r);
                };
                match cmd["type"].as_str().unwrap_or_default() {
                    "fork" => {
                        let entry = cmd["entryId"].as_str().unwrap_or_default().to_owned();
                        let text = std::fs::read_to_string(&session_file).unwrap_or_default();
                        let lines: Vec<&str> = text.lines().collect();
                        let at = lines.iter().position(|l| {
                            serde_json::from_str::<Value>(l).is_ok_and(|v| {
                                v["id"] == entry
                                    && v["type"] == "message"
                                    && v["message"]["role"] == "user"
                            })
                        });
                        match at {
                            None => {
                                let mut r = json!({"type":"response","command":"fork",
                                    "success":false,"error":"Invalid entry ID for forking"});
                                if let Some(id) = &id {
                                    r["id"] = id.clone();
                                }
                                emit(r);
                            }
                            Some(_) if std::env::var("FAKE_PI_FORK").as_deref() == Ok("cancel") => {
                                reply("fork", true, json!({"cancelled": true}))
                            }
                            Some(at) => {
                                let value: Value = serde_json::from_str(lines[at]).unwrap();
                                let content = &value["message"]["content"];
                                let message =
                                    content.as_str().map(str::to_owned).unwrap_or_else(|| {
                                        content[0]["text"].as_str().unwrap_or_default().to_owned()
                                    });
                                let new_id = format!("fork-{}", std::process::id());
                                let target =
                                    format!("{session_dir}/20260101T000000_{new_id}.jsonl");
                                let header = json!({"type": "session", "id": new_id,
                                    "parentSession": session_file});
                                let mut out = format!("{header}\n");
                                for l in &lines[..at] {
                                    if serde_json::from_str::<Value>(l)
                                        .is_ok_and(|v| v["type"] != "session")
                                    {
                                        out.push_str(l);
                                        out.push('\n');
                                    }
                                }
                                std::fs::write(&target, out).unwrap();
                                session_file = target;
                                forked_id = Some(new_id);
                                reply("fork", true, json!({"text": message, "cancelled": false}));
                            }
                        }
                    }
                    "get_state" => reply(
                        "get_state",
                        true,
                        json!({
                            "sessionFile": session_file,
                            "sessionId": forked_id.as_deref().or(session_id.as_deref()).unwrap_or("fake"),
                            "cwd": cwd,
                            "model": model.as_ref().map(|m| json!({"id": m})),
                            "isStreaming": run.is_some(),
                        }),
                    ),
                    "get_available_models" => {
                        if std::env::var("FAKE_PI_MODELS_EXIT").is_ok() {
                            std::process::exit(4);
                        }
                        if std::env::var("FAKE_PI_MODELS_FAIL").is_ok() {
                            let mut r = json!({"type":"response","command":"get_available_models",
                                "success":false,"error":"No API key for provider"});
                            if let Some(id) = &id {
                                r["id"] = id.clone();
                            }
                            emit(r);
                            continue;
                        }
                        let model = |p: &str, i: &str, reasoning: bool| {
                            json!({"id": i, "name": format!("Name {i}"), "api": "openai-completions",
                                "provider": p, "reasoning": reasoning, "input": ["text"],
                                "contextWindow": 1000, "maxTokens": 100})
                        };
                        reply(
                            "get_available_models",
                            true,
                            json!({"models": [model("fast", "f1", false), model("deep", "d1", true),
                                model("deep", "d2", true), model("deep", "broken", true)]}),
                        );
                    }
                    "set_model" => {
                        let key = format!(
                            "{}/{}",
                            cmd["provider"].as_str().unwrap_or_default(),
                            cmd["modelId"].as_str().unwrap_or_default()
                        );
                        if key == "deep/new" && !knows_new_model {
                            let mut r = json!({"type":"response","command":"set_model",
                                "success":false,"error":format!("Model not found: {key}")});
                            if let Some(id) = &id {
                                r["id"] = id.clone();
                            }
                            emit(r);
                        } else if key == "deep/broken" {
                            let mut r = json!({"type":"response","command":"set_model",
                                "success":false,"error":"No API key"});
                            if let Some(id) = &id {
                                r["id"] = id.clone();
                            }
                            emit(r);
                        } else {
                            current_model = Some(key);
                            reply("set_model", true, json!({"id": cmd["modelId"]}));
                        }
                    }
                    "get_available_thinking_levels" => {
                        let levels = match current_model.as_deref() {
                            Some("deep/d1") => json!(["off", "low", "high"]),
                            Some("deep/d2") => json!(["off", "low", "medium", "high", "max"]),
                            _ => json!(["off"]),
                        };
                        reply(
                            "get_available_thinking_levels",
                            true,
                            json!({"levels": levels}),
                        );
                    }
                    "get_entries" if std::env::var("FAKE_PI_REAL_ENTRIES").is_ok() => {
                        let text = std::fs::read_to_string(&session_file).unwrap_or_default();
                        let mut entries: Vec<Value> = text
                            .lines()
                            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                            .filter(|v| v["type"] != "session")
                            .collect();
                        let mut known = true;
                        if let Some(since) = cmd["since"].as_str() {
                            match entries.iter().position(|e| e["id"] == since) {
                                Some(at) => entries = entries.split_off(at + 1),
                                None => known = false,
                            }
                        }
                        if known {
                            let leaf = entries.last().map(|e| e["id"].clone());
                            reply(
                                "get_entries",
                                true,
                                json!({"entries": entries, "leafId": leaf}),
                            );
                        } else {
                            reply("get_entries", false, json!(null));
                        }
                    }
                    "get_entries" => reply(
                        "get_entries",
                        true,
                        json!({"entries": [{"type": "fake_entry"}], "cursor": "c1"}),
                    ),
                    "prompt" => {
                        let message = cmd["message"].as_str().unwrap_or_default().to_owned();
                        if run.is_some() {
                            // Like pi: a plain prompt during a run is an error.
                            if cmd.get("streamingBehavior").is_none() {
                                let mut r = json!({"type":"response","command":"prompt","success":false,
                                    "error":"Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."});
                                if let Some(id) = &id {
                                    r["id"] = id.clone();
                                }
                                emit(r);
                                continue;
                            }
                            reply("prompt", true, json!({"disposition":"queued"}));
                            if cmd["streamingBehavior"] == "steer" {
                                queue.0.push(message);
                            } else {
                                queue.1.push(message);
                            }
                            emit_queue(&queue);
                            continue;
                        }
                        reply("prompt", true, json!({"disposition":"started"}));
                        current = message.clone();
                        match message.as_str() {
                            "fail" => {
                                emit(json!({"type":"agent_start"}));
                                run = Some(Run::Fail);
                            }
                            "exit" => std::process::exit(3),
                            "long" => {
                                emit(json!({"type":"agent_start"}));
                                run = Some(Run::Long);
                            }
                            "uitimeout" => {
                                emit(json!({"type":"agent_start"}));
                                ui_id = "ui-timeout".to_owned();
                                emit(json!({"type":"extension_ui_request","id":ui_id,
                                    "method":"confirm","title":"Quick","message":"?","timeout":100}));
                                run = Some(Run::Long);
                            }
                            "ui" => {
                                emit(json!({"type":"agent_start"}));
                                ui_id = format!("ui-{}", std::process::id());
                                emit(json!({"type":"extension_ui_request","id":ui_id,
                                    "method":"confirm","title":"Run it?","message":"Sure?"}));
                                run = Some(Run::Ui);
                            }
                            "bigevent" => {
                                emit(json!({"type":"agent_start"}));
                                emit(delta(&"x".repeat(20 * 1024 * 1024)));
                                run = Some(Run::Short { left: 0 });
                            }
                            "unicode" => {
                                emit(json!({"type":"agent_start"}));
                                emit(delta("a\u{2028}b\u{2029}c"));
                                run = Some(Run::Short { left: 0 });
                            }
                            _ => {
                                emit(json!({"type":"agent_start"}));
                                emit(json!({"type":"extension_ui_request","id":"note-1",
                                    "method":"notify","message":"hello"}));
                                run = Some(Run::Short { left: 3 });
                            }
                        }
                    }
                    "abort" => {
                        reply("abort", true, Value::Null);
                        if run.is_some() {
                            finish(&mut run, "aborted", &current, &mut queue);
                        }
                    }
                    "extension_ui_response" => {
                        if matches!(run, Some(Run::Ui)) && cmd["id"] == json!(ui_id) {
                            let text = match cmd.get("confirmed").and_then(Value::as_bool) {
                                Some(c) => format!("confirmed:{c}"),
                                None => "cancelled".to_owned(),
                            };
                            emit(delta(&text));
                            finish(&mut run, "done", &current, &mut queue);
                        }
                    }
                    "get_commands" => reply(
                        "get_commands",
                        true,
                        json!({"commands": [
                            {"name": "review", "description": "Review the diff", "source": "prompt",
                             "sourceInfo": {"path": "/ws/.agent/prompts/review.md", "source": "local",
                                "scope": "user", "origin": "top-level"}},
                            {"name": "skill:docs", "source": "skill",
                             "sourceInfo": {"path": "/ws/.agent/skills/docs/SKILL.md", "source": "local",
                                "scope": "user", "origin": "top-level"}},
                            {"name": "mcp", "description": "MCP servers", "source": "extension",
                             "sourceInfo": {"path": "builtin:mcp", "source": "builtin",
                                "scope": "user", "origin": "top-level"}}
                        ]}),
                    ),
                    "compact" => {
                        emit(json!({"type":"compaction_start","reason":"manual"}));
                        let summary = format!(
                            "summary:{}",
                            cmd["customInstructions"].as_str().unwrap_or_default()
                        );
                        reply(
                            "compact",
                            true,
                            json!({"summary": summary, "firstKeptEntryId": "e1",
                                "tokensBefore": 100, "estimatedTokensAfter": 10}),
                        );
                        emit(
                            json!({"type":"compaction_end","reason":"manual","aborted":false,
                            "willRetry":false}),
                        );
                    }
                    "get_session_stats" => match std::env::var("FAKE_PI_STATS").as_deref() {
                        Ok("null") => reply(
                            "get_session_stats",
                            true,
                            json!({"userMessages": 1, "assistantMessages": 1, "toolCalls": 0,
                                "toolResults": 0, "totalMessages": 2,
                                "tokens": {"input": 3, "output": 2, "cacheRead": 0,
                                    "cacheWrite": 0, "total": 5},
                                "cost": 0.5,
                                "contextUsage": {"tokens": null, "contextWindow": 1000,
                                    "percent": null}}),
                        ),
                        Ok(_) => reply(
                            "get_session_stats",
                            true,
                            json!({"userMessages": 1, "assistantMessages": 1, "toolCalls": 0,
                                "toolResults": 0, "totalMessages": 2,
                                "tokens": {"input": 3, "output": 2, "cacheRead": 0,
                                    "cacheWrite": 0, "total": 5},
                                "cost": 0.5,
                                "contextUsage": {"tokens": 5, "contextWindow": 1000,
                                    "percent": 0.5}}),
                        ),
                        Err(_) => reply("get_session_stats", false, json!({"error": "off"})),
                    },
                    "bash" => {
                        let command = cmd["command"].as_str().unwrap_or_default();
                        if command == "hang" {
                            hanging_bash = Some(id.clone().unwrap_or(Value::Null));
                            continue;
                        }
                        emit(json!({"type":"bash_execution_update","id":"b1",
                            "delta": format!("ran {command}\n")}));
                        reply(
                            "bash",
                            true,
                            json!({"output": format!("ran {command}\n"), "exitCode": 0,
                                "cancelled": false, "truncated": false,
                                "excludeFromContext": cmd["excludeFromContext"]}),
                        );
                    }
                    "abort_bash" => {
                        reply("abort_bash", true, Value::Null);
                        if let Some(bash_id) = hanging_bash.take() {
                            emit(json!({"id": bash_id, "type":"response","command":"bash",
                                "success":true,"data":{"output":"","cancelled":true,
                                "truncated":false}}));
                        }
                    }
                    "abort_retry" => reply("abort_retry", true, Value::Null),
                    "clear_queue" => {
                        let (steering, follow_up) = std::mem::take(&mut queue);
                        reply(
                            "clear_queue",
                            true,
                            json!({"steering": steering, "followUp": follow_up}),
                        );
                        emit_queue(&queue);
                    }
                    "export_html" => {
                        let path = cmd["outputPath"].as_str().unwrap_or("export.html");
                        // Like pi: `writeFileSync` does not make the directory.
                        match std::fs::write(path, "<html>export</html>") {
                            Ok(()) => reply("export_html", true, json!({"path": path})),
                            Err(e) => {
                                let mut r = json!({"type":"response","command":"export_html",
                                    "success":false,"error":e.to_string()});
                                if let Some(id) = &id {
                                    r["id"] = id.clone();
                                }
                                emit(r);
                            }
                        }
                    }
                    other => reply(other, false, json!({"error": "unknown command"})),
                }
            }
        }
    }
}

fn delta(text: &str) -> Value {
    json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":text}})
}

fn emit_queue(queue: &(Vec<String>, Vec<String>)) {
    emit(json!({"type":"queue_update","steering":queue.0,"followUp":queue.1}));
}

fn finish(run: &mut Option<Run>, how: &str, prompt: &str, queue: &mut (Vec<String>, Vec<String>)) {
    *run = None;
    // An abort clears the queue. A normal end delivers the first queued prompt.
    if !(queue.0.is_empty() && queue.1.is_empty()) {
        if how == "aborted" {
            queue.0.clear();
            queue.1.clear();
        } else if !queue.0.is_empty() {
            queue.0.remove(0);
        } else {
            queue.1.remove(0);
        }
        emit_queue(queue);
    }
    let stop = match how {
        "done" => "stop",
        other => other,
    };
    emit(
        json!({"type":"agent_end","stopReason":how,"willRetry":false,"messages":[
        {"role":"user","content":prompt},
        {"role":"assistant","stopReason":stop,"content":[{"type":"text","text":format!("answer to {prompt}")}],
         "usage":{"input":3,"output":2,"cost":{"total":0.5}}}]}),
    );
    emit(json!({"type":"agent_settled"}));
}
