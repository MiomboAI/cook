//! Integration tests for the file-spool kernel, 3-tier Bitter-Lesson memory, timers, and plugins.

use cook::engine::{Engine, InterruptMask, MockEngine, PluginEngine, TurnRequest, TurnResult};
use cook::kernel::{run_kernel, run_kernel_with_fallback, KernelExit};
use cook::store::{
    create_private_dirs, next_id, now_ms, Address, Event, EventKind, InboxSpool, Layout, Outbound,
    TimerStore, TrustTier,
};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn agent_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cook"))
}

fn repo_plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins")
}

fn temp_layout(tag: &str) -> Layout {
    let dir = std::env::temp_dir().join(format!(
        "agent-v3-it-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    create_private_dirs(&dir).expect("temp dir");
    Layout::new(dir)
}

fn wait_ready(layout: &Layout) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !layout.ready_path().exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(layout.ready_path().exists(), "kernel did not reach READY");
}

fn wait_outbox(layout: &Layout, plugin: &str, count: usize, timeout: Duration) -> Vec<Outbound> {
    let dir = layout.outbox_dir(plugin);
    let deadline = Instant::now() + timeout;
    loop {
        let mut msgs = Vec::new();
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
                .collect();
            paths.sort();
            for p in paths {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(msg) = serde_json::from_str::<Outbound>(&raw) {
                        msgs.push(msg);
                    }
                }
            }
        }
        if msgs.len() >= count || Instant::now() >= deadline {
            return msgs;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn kernel_bootstraps_identity_l0_memory_logs_l2_and_queries_l1_fts5() {
    let layout = temp_layout("memory-tiers");
    fs::write(layout.identity_path(), "You are Data.").expect("identity");
    fs::write(layout.system_path(), "Custom rules.").expect("system");
    fs::write(
        layout.memory_cache_path(),
        "- User lives in Lisbon (ref seq 1)",
    )
    .expect("l0 cache");

    type PromptLog = Arc<Mutex<Vec<(Option<String>, Option<String>, String)>>>;
    let prompts: PromptLog = Arc::new(Mutex::new(Vec::new()));
    let turn_num = Arc::new(AtomicUsize::new(0));
    let engine = {
        let prompts = Arc::clone(&prompts);
        let turn_num = Arc::clone(&turn_num);
        Arc::new(MockEngine::from_fn(move |req| {
            let n = turn_num.fetch_add(1, Ordering::SeqCst);
            prompts.lock().expect("prompts").push((
                req.session_id.map(str::to_string),
                req.system.map(str::to_string),
                req.prompt.to_string(),
            ));
            match n {
                0 => Ok(TurnResult {
                    response: "Noted: Blue Bottle latte preference.".into(),
                    session_id: Some("sess-42".into()),
                    served_model: Some("neon".into()),
                    usage: None,
                    ..TurnResult::default()
                }),
                1 => Ok(TurnResult {
                    response: "SILENCE".into(),
                    session_id: Some("sess-42".into()),
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                _ => Ok(TurnResult {
                    response: "Second visible reply.".into(),
                    session_id: Some("sess-42".into()),
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
            }
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:coffee").expect("addr");
    for (i, text) in [
        "Still doing Blue Bottle if I'm out early enough.",
        "Ambient chatter",
        "Follow-up question",
    ]
    .into_iter()
    .enumerate()
    {
        spool
            .push(&Event {
                id: format!("m-{i}"),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: text.into(),
                ts_ms: now_ms() + i as u64,
                from_bot: false,
                ambient: i == 1,
                addressed_to_other: false,
            })
            .expect("push");
    }

    let replies = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].text, "Noted: Blue Bottle latte preference.");
    assert_eq!(replies[1].text, "Second visible reply.");

    // Verify first turn saw identity.md, system.md, AND L0 memory.md in `system`, while resumed turn did not.
    let seen = prompts.lock().expect("prompts");
    assert_eq!(seen.len(), 3);
    let sys0 = seen[0].1.as_deref().expect("turn 1 system prompt");
    assert!(sys0.contains("You are Data."));
    assert!(sys0.contains("Custom rules."));
    assert!(sys0.contains("User lives in Lisbon"));
    assert_eq!(seen[1].0.as_deref(), Some("sess-42"));
    assert!(
        seen[1].1.is_none(),
        "resumed turn must not re-send system bootstrap"
    );
    assert!(!seen[1].2.contains("User lives in Lisbon"));
    drop(seen);

    // Exercise L1 SQLite FTS5 + SQL memory plugin via `cook ctl memory ...`.
    let run_mem = |args: &[&str]| -> Value {
        let out = Command::new(agent_bin())
            .arg("ctl")
            .arg("memory")
            .args(args)
            .env("COOK_ROOT", layout.root())
            .env("COOK_PLUGINS_DIR", repo_plugins_dir())
            .output()
            .expect("run memory ctl");
        assert!(
            out.status.success(),
            "memory {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("valid json")
    };

    let search = run_mem(&["search", "Blue Bottle"]);
    assert!(search["count"].as_u64().unwrap_or(0) >= 2);

    let read = run_mem(&["read", "--from", "1", "--to", "10"]);
    assert_eq!(
        read["count"].as_u64(),
        Some(6),
        "3 inbound + 3 outbound verbatim events"
    );

    let sessions = run_mem(&["sessions"]);
    assert_eq!(sessions["sessions"][0]["addr"], "cli:coffee");

    let sql = run_mem(&[
        "sql",
        "SELECT COUNT(*) AS n FROM events WHERE direction = 'out'",
    ]);
    assert_eq!(sql["rows"][0]["n"], 3);

    // Read-only SQL must reject mutations!
    let mut_out = Command::new(agent_bin())
        .args(["ctl", "memory", "sql", "DELETE FROM events"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_PLUGINS_DIR", repo_plugins_dir())
        .output()
        .expect("run read-only check");
    assert!(!mut_out.status.success(), "read-only SQL must block DELETE");

    let desc = run_mem(&["describe"]);
    assert_eq!(desc["total_events"], 6);
    assert_eq!(desc["hot_cache_exists"], true);
    assert_eq!(desc["schema_version"], "4");

    // Verify Porter stemming (`preferences` -> `preference`), BM25 OR-fallback, --context, and read --tail!
    let stem = run_mem(&["search", "preferences", "--context", "1"]);
    assert!(stem["count"].as_u64().unwrap_or(0) >= 1);
    assert!(stem["matches"][0]["context"]
        .as_array()
        .is_some_and(|c| !c.is_empty()));

    let or_hit = run_mem(&["search", "what nonmatchingword latte did we mention"]);
    assert!(or_hit["count"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(or_hit["match_mode"], "bm25_or");

    let tail = run_mem(&["read", "--tail", "2"]);
    assert_eq!(tail["count"].as_u64(), Some(2));

    // Verify rich self-introspection via `cook ctl status` (never leaks .env secret values!).
    fs::write(
        layout.root().join(".env"),
        "COOK_SECRET_TEST_KEY=super-secret-value-999\n",
    )
    .expect("write .env");
    let status_out = Command::new(agent_bin())
        .args(["ctl", "status"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_PLUGINS_DIR", repo_plugins_dir())
        .output()
        .expect("run ctl status");
    assert!(status_out.status.success());
    let status_raw = String::from_utf8_lossy(&status_out.stdout);
    assert!(!status_raw.contains("super-secret-value-999"));
    let status_json: serde_json::Value = serde_json::from_str(&status_raw).expect("status json");
    assert_eq!(status_json["runtime"]["kind"], "mock");
    assert!(status_json["host"]["hostname"]
        .as_str()
        .is_some_and(|h| !h.is_empty()));
    assert_eq!(status_json["host"]["os"], std::env::consts::OS);
    assert_eq!(status_json["host"]["arch"], std::env::consts::ARCH);
    assert_eq!(
        status_json["workdir"].as_str(),
        Some(layout.workspace_dir().to_string_lossy().as_ref())
    );
    assert!(layout.workspace_dir().is_dir());
    assert!(status_json["subagents"].is_object());
    assert!(status_json["self_mod"]["binary"].as_str().is_some());
    assert!(status_json["self_mod"]["source_dir"].as_str().is_some());
    assert!(status_json["workspace"]["env_keys"]
        .as_array()
        .is_some_and(|a| a.iter().any(|k| k == "COOK_SECRET_TEST_KEY")));

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn kernel_runs_parallel_addresses_fires_timers_and_executes_plugin_engine() {
    let layout = temp_layout("parallel-timer-plugin");
    let script = r#"
body=$(cat)
printf '{"response":"addr=%s last=%s","session_id":"plg-1"}\n' "$COOK_ADDR" "$(printf '%s' "$body" | tail -n 1)"
"#;
    let engine: Arc<dyn Engine> = Arc::new(PluginEngine::new(
        "sh",
        vec!["-c".into(), script.into()],
        Duration::from_secs(5),
    ));

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    // Schedule a 1-second timer directly into the lock-free state/timers/ directory.
    let addr = Address::try_new("cli:wake").expect("addr");
    TimerStore::new(layout.timers_dir())
        .schedule(addr.clone(), 1, "check build", now_ms())
        .expect("schedule");

    // Also push two different addresses simultaneously.
    let spool = InboxSpool::new(layout.inbox_dir());
    for room in ["cli:a", "cli:b"] {
        spool
            .push(&Event {
                id: next_id("par"),
                addr: Address::try_new(room).expect("addr"),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: format!("ping-{room}"),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    }

    let replies = wait_outbox(&layout, "cli", 3, Duration::from_secs(5));
    assert_eq!(replies.len(), 3);
    assert!(replies.iter().any(|m| m.addr == addr
        && m.text.contains("addr=cli:wake")
        && m.text.contains("Wake-up: check build")));

    // Trigger reload via file marker (`cook ctl reload`).
    cook::ctl::trigger_reload(&layout).expect("reload");
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Reload);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn cross_session_introspection_lists_live_active_turns_and_reads_other_transcripts() {
    let layout = temp_layout("cross-session");
    let hold_b = Arc::new(AtomicBool::new(true));
    let entered_b = Arc::new(AtomicBool::new(false));

    let engine = {
        let hold_b = Arc::clone(&hold_b);
        let entered_b = Arc::clone(&entered_b);
        let sessions_dir = layout.sessions_dir();
        Arc::new(MockEngine::from_fn(move |req| {
            if req.prompt.contains("LONG_RUNNING_THREAD_B") {
                entered_b.store(true, Ordering::SeqCst);
                while hold_b.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(15));
                }
                return Ok(TurnResult {
                    response: "Thread B finished.".into(),
                    session_id: Some("sess-beta".into()),
                    served_model: Some("test-model".into()),
                    usage: None,
                    ..TurnResult::default()
                });
            }
            // Write a realistic ApiEngine session transcript for Thread A (including a tool call!)
            cook::store::write_json_atomic(
                &sessions_dir.join("sess-alpha.json"),
                &serde_json::json!({
                    "system": "sys",
                    "messages": [
                        { "role": "user", "content": "Inspect prod-db-2" },
                        { "role": "tool", "tool_call_id": "c1", "content": "QUOTA_CODE=DISK-4091" },
                        { "role": "assistant", "content": "Checked prod-db-2 cleanly." }
                    ]
                }),
            )
            .expect("write session");
            Ok(TurnResult {
                response: "Checked prod-db-2 cleanly.".into(),
                session_id: Some("sess-alpha".into()),
                served_model: Some("test-model".into()),
                usage: None,
                ..TurnResult::default()
            })
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr_a = Address::try_new("slack:channel:C1:100").expect("addr a");
    let addr_b = Address::try_new("slack:channel:C2:200").expect("addr b");

    spool
        .push(&Event {
            id: "a1".into(),
            addr: addr_a.clone(),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "Inspect prod-db-2".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push a");
    assert_eq!(
        wait_outbox(&layout, "slack", 1, Duration::from_secs(5)).len(),
        1
    );

    // Start long in-flight turn on Thread B.
    spool
        .push(&Event {
            id: "b1".into(),
            addr: addr_b.clone(),
            kind: EventKind::Message,
            sender: "alice".into(),
            sender_id: None,
            trust: Some(TrustTier::Peer),
            text: "LONG_RUNNING_THREAD_B work in progress".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push b");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !entered_b.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(entered_b.load(Ordering::SeqCst));

    // From an unrelated third thread (`slack:dm:D9`), inspect ALL sessions (live + completed)!
    let list_out = Command::new(agent_bin())
        .args(["ctl", "sessions"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_ADDR", "slack:dm:D9")
        .output()
        .expect("ctl sessions");
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("sessions json");
    assert_eq!(list_json["active_count"], 1);
    assert_eq!(list_json["total"], 2);
    let sess_arr = list_json["sessions"].as_array().expect("sessions array");
    // Active turn sorts first!
    assert_eq!(sess_arr[0]["addr"], "slack:channel:C2:200");
    assert_eq!(sess_arr[0]["in_flight"], true);
    assert_eq!(sess_arr[0]["in_flight_sender"], "alice");
    assert!(sess_arr[0]["in_flight_preview"]
        .as_str()
        .unwrap_or("")
        .contains("LONG_RUNNING_THREAD_B"));

    // Inspect Thread A's full transcript (including tool output) by addr AND by session_id!
    for target in ["slack:channel:C1:100", "sess-alpha"] {
        let det_out = Command::new(agent_bin())
            .args(["ctl", "session", target, "--tail", "10"])
            .env("COOK_ROOT", layout.root())
            .output()
            .expect("ctl session");
        assert!(
            det_out.status.success(),
            "session {target} failed: {}",
            String::from_utf8_lossy(&det_out.stderr)
        );
        let det: Value = serde_json::from_slice(&det_out.stdout).expect("session json");
        assert_eq!(det["addr"], "slack:channel:C1:100");
        assert_eq!(det["session_id"], "sess-alpha");
        assert_eq!(det["transcript_total"], 3);
        assert!(det["transcript"].to_string().contains("DISK-4091"));
        assert_eq!(det["recent_events"].as_array().map_or(0, Vec::len), 2);
    }

    // Release Thread B and verify `active_count` returns to 0 once the worker clears `run/active.json`.
    hold_b.store(false, Ordering::SeqCst);
    assert_eq!(
        wait_outbox(&layout, "slack", 2, Duration::from_secs(5)).len(),
        2
    );
    let drain_deadline = Instant::now() + Duration::from_secs(3);
    let mut after_json = serde_json::json!({});
    while Instant::now() < drain_deadline {
        let active_after = Command::new(agent_bin())
            .args(["ctl", "sessions", "--active"])
            .env("COOK_ROOT", layout.root())
            .output()
            .expect("ctl sessions --active");
        after_json = serde_json::from_slice(&active_after.stdout).expect("json");
        if after_json["active_count"] == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(after_json["active_count"], 0);

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn kernel_composes_default_system_prompt_dynamically_from_plugin_prompt_hints() {
    let layout = temp_layout("plugin-hints");
    let custom_dir = layout.root().join("plugins").join("customtool");
    create_private_dirs(&custom_dir).expect("mkdir");
    fs::write(
        custom_dir.join("plugin.json"),
        r#"{"name":"customtool","kind":"tool","prompt_hint":"Custom widget (`cook ctl customtool ping`): dynamic test hint."}"#,
    )
    .expect("manifest");
    // Unconfigured opt-in comms plugin must NOT leak its prompt_hint until its config file exists!
    let optin_comms = layout.root().join("plugins").join("comms").join("optin");
    create_private_dirs(&optin_comms).expect("mkdir optin");
    fs::write(
        optin_comms.join("plugin.json"),
        r#"{"name":"optin","kind":"comms","config_files":["optin.json"],"prompt_hint":"Opt-in comms hint (`optin`)."}"#,
    )
    .expect("optin manifest");

    let seen_sys = Arc::new(Mutex::new(String::new()));
    let seen_prompt = Arc::new(Mutex::new(String::new()));
    let engine = {
        let seen_sys = Arc::clone(&seen_sys);
        let seen_prompt = Arc::clone(&seen_prompt);
        Arc::new(MockEngine::from_fn(move |req| {
            if let Some(sys) = req.system {
                *seen_sys.lock().expect("sys") = sys.to_string();
            }
            *seen_prompt.lock().expect("prompt") = req.prompt.to_string();
            Ok(TurnResult {
                response: "ok".into(),
                session_id: Some("s1".into()),
                served_model: None,
                usage: None,
                ..TurnResult::default()
            })
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "h1".into(),
            addr: Address::try_new("cli:hints").expect("addr"),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "hi".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");
    assert_eq!(
        wait_outbox(&layout, "cli", 1, Duration::from_secs(5)).len(),
        1
    );

    let sys = seen_sys.lock().expect("sys").clone();
    assert!(
        sys.contains("[Discovered Plugins]") && sys.contains("cook ctl customtool ping"),
        "expected dynamic plugin prompt_hint in default system prompt, got:\n{sys}"
    );
    assert!(
        !sys.contains("Opt-in comms hint"),
        "unconfigured comms plugin must stay omitted from default system prompt, got:\n{sys}"
    );
    let p1 = seen_prompt.lock().expect("prompt").clone();
    assert!(
        p1.contains("[message from derek (owner) on cli:hints "),
        "expected unified TrustTier stamp in prompt header, got:\n{p1}"
    );

    // Once `optin.json` exists in $COOK_ROOT, a new thread automatically sees its prompt_hint!
    fs::write(layout.root().join("optin.json"), "{}\n").expect("optin.json");
    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "h2".into(),
            addr: Address::try_new("cli:hints2").expect("addr"),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "hi again".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push h2");
    assert_eq!(
        wait_outbox(&layout, "cli", 2, Duration::from_secs(5)).len(),
        2
    );
    let sys2 = seen_sys.lock().expect("sys2").clone();
    assert!(
        sys2.contains("Opt-in comms hint"),
        "configured comms plugin must appear in default system prompt, got:\n{sys2}"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn plugin_engine_accumulates_usage_telemetry_and_honors_mid_turn_cancel() {
    use cook::ctl::{dispatch_ctl, CtlDispatch};
    use std::os::unix::fs::PermissionsExt;

    let layout = temp_layout("plugin_usage_cancel");
    layout.ensure_dirs().expect("dirs");

    let eng_script = layout.root().join("fake_usage_engine.py");
    fs::write(
        &eng_script,
        r#"#!/usr/bin/env python3
import json, sys, time
prompt = sys.stdin.read()
if "SLEEP_FOR_CANCEL" in prompt:
    time.sleep(15)
    print(json.dumps({"response": "should have been cancelled"}))
else:
    print(json.dumps({
        "response": "telemetry-ok",
        "session_id": "cli-sess-1",
        "served_model": "fake-cli-model",
        "usage": {"input_tokens": 1000, "output_tokens": 250, "cache_read_tokens": 500, "cost_usd": 0.0025},
    }))
"#,
    )
    .expect("write fake engine");
    fs::set_permissions(&eng_script, fs::Permissions::from_mode(0o755)).expect("chmod");

    let engine: Arc<dyn Engine> = Arc::new(PluginEngine::new(
        &eng_script,
        Vec::new(),
        Duration::from_secs(20),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };

    let inbox = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:usage").expect("addr");
    for n in 1..=2 {
        inbox
            .push(&Event {
                id: format!("u-{n}"),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: format!("ping {n}"),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    }

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut usage_ok = false;
    while Instant::now() < deadline {
        if let Ok(CtlDispatch::InProcess(raw)) =
            dispatch_ctl(&layout, &["session".into(), "cli:usage".into()], None)
        {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if val["usage"]["turns"].as_u64() == Some(2) {
                    assert_eq!(val["usage"]["input_tokens"].as_u64(), Some(2000));
                    assert_eq!(val["usage"]["output_tokens"].as_u64(), Some(500));
                    assert_eq!(val["usage"]["cache_read_tokens"].as_u64(), Some(1000));
                    assert!(val["usage"]["cache_hit_pct"].as_f64().unwrap_or(0.0) > 30.0);
                    assert!(
                        (val["usage"]["cost_usd"].as_f64().unwrap_or(0.0) - 0.005).abs() < 1e-6
                    );
                    usage_ok = true;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        usage_ok,
        "expected accumulated CLI usage telemetry across 2 turns"
    );

    // Push slow turn and cancel mid-flight via `cook ctl cancel` -> must abort subprocess group swiftly!
    let cancel_addr = Address::try_new("cli:slow").expect("addr");
    inbox
        .push(&Event {
            id: "slow-1".into(),
            addr: cancel_addr,
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "SLEEP_FOR_CANCEL".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push slow");

    let active_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < active_deadline {
        if let Ok(raw) = fs::read_to_string(layout.active_turns_path()) {
            if raw.contains("cli:slow") {
                break;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let cancel_t0 = Instant::now();
    let _ = dispatch_ctl(&layout, &["cancel".into(), "cli:slow".into()], None).expect("cancel");

    let mut got_cancel_reply = false;
    while Instant::now() < cancel_t0 + Duration::from_secs(5) {
        if let Ok(entries) = fs::read_dir(layout.outbox_dir("cli")) {
            for ent in entries.flatten() {
                if let Ok(raw) = fs::read_to_string(ent.path()) {
                    if raw.contains("cli:slow") && raw.contains("cancelled") {
                        got_cancel_reply = true;
                        break;
                    }
                }
            }
        }
        if got_cancel_reply {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        got_cancel_reply && cancel_t0.elapsed() < Duration::from_secs(4),
        "expected CLI plugin subprocess to abort swiftly on ctl cancel"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn reset_command_drops_session_without_engine_call_and_failed_turns_are_logged() {
    let layout = temp_layout("reset_cmd");
    layout.ensure_dirs().expect("dirs");
    let calls = Arc::new(Mutex::new(Vec::<(Option<String>, bool, String)>::new()));
    let engine = {
        let calls = Arc::clone(&calls);
        Arc::new(MockEngine::from_fn(move |req| {
            calls.lock().expect("calls").push((
                req.session_id.map(str::to_string),
                req.system.is_some(),
                req.prompt.to_string(),
            ));
            if req.prompt.contains("BOOM") {
                return Err(cook::error::Error::msg("upstream quota exhausted"));
            }
            Ok(TurnResult {
                response: "ok".into(),
                session_id: Some("sess-1".into()),
                served_model: Some("mock".into()),
                usage: None,
                ..TurnResult::default()
            })
        }))
    };
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    let inbox = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:reset").expect("addr");
    let push = |id: &str, text: &str, trust: TrustTier| {
        inbox
            .push(&Event {
                id: id.into(),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(trust),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    };
    let threads = cook::store::ThreadStore::new(layout.threads_dir());
    let sid = || {
        threads
            .load(&addr)
            .expect("load")
            .and_then(|r| r.session_id)
    };

    push("m1", "hello", TrustTier::Owner);
    wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
    assert_eq!(sid().as_deref(), Some("sess-1"));

    // Owner `/reset` (case/whitespace-insensitive) drops the session WITHOUT an engine call.
    push("m2", "  /RESET ", TrustTier::Owner);
    let outs = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));
    assert!(
        outs[1].text.contains("Session reset"),
        "got {:?}",
        outs[1].text
    );
    assert_eq!(sid(), None);
    assert_eq!(
        calls.lock().expect("calls").len(),
        1,
        "reset must not call the engine"
    );

    // Next message starts fresh: no session id, full system prompt resent.
    push("m3", "hello again", TrustTier::Owner);
    wait_outbox(&layout, "cli", 3, Duration::from_secs(5));
    {
        let c = calls.lock().expect("calls");
        assert_eq!(c[1].0, None);
        assert!(c[1].1, "fresh session must resend system prompt");
    }

    // External senders cannot reset.
    push("m4", "/reset", TrustTier::External);
    let outs = wait_outbox(&layout, "cli", 4, Duration::from_secs(5));
    assert!(
        outs[3].text.contains("Only an owner or lead"),
        "got {:?}",
        outs[3].text
    );
    assert_eq!(sid().as_deref(), Some("sess-1"));

    // Failed turns are recorded in L2 memory, not just stderr.
    push("m5", "BOOM please", TrustTier::Owner);
    let outs = wait_outbox(&layout, "cli", 5, Duration::from_secs(5));
    assert!(outs[4].text.starts_with("(turn failed:"));
    let log = fs::read_to_string(layout.root().join("state/memory/events.jsonl")).expect("events");
    assert!(
        log.contains("(turn failed: upstream quota exhausted)"),
        "failure must be logged"
    );
    assert!(log.contains("Session reset."), "reset ack must be logged");

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn plugin_engine_streams_partials_to_outbox_then_finalizes_same_message() {
    use std::os::unix::fs::PermissionsExt;

    let layout = temp_layout("plugin_stream");
    layout.ensure_dirs().expect("dirs");
    let script = layout.root().join("fake_stream_engine.py");
    fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, os, sys, time
sys.stdin.read()
words = ["Streaming ", "replies ", "arrive ", "word ", "by ", "word ", "so ", "Slack ", "feels ", "live ", "and ", "fast."]
text = ""
if os.environ.get("COOK_STREAM") == "1":
    for w in words:
        text += w
        print(json.dumps({"partial": text}), flush=True)
        time.sleep(0.12)
print(json.dumps({"response": "".join(words), "session_id": "st-1"}), flush=True)
"#,
    )
    .expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

    let engine: Arc<dyn Engine> = Arc::new(PluginEngine::new(
        &script,
        Vec::new(),
        Duration::from_secs(20),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "s1".into(),
            addr: Address::try_new("cli:stream").expect("addr"),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "stream please".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");

    // Partials are written then consumed by comms plugins; here nothing consumes them, so all remain.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut outs = Vec::new();
    while Instant::now() < deadline {
        outs = wait_outbox(&layout, "cli", 1, Duration::from_millis(200));
        if outs.iter().any(|o| !o.partial) {
            break;
        }
    }
    let partials: Vec<_> = outs.iter().filter(|o| o.partial).collect();
    let finals: Vec<_> = outs.iter().filter(|o| !o.partial).collect();
    assert!(
        !partials.is_empty(),
        "expected live partial outbox messages, got {outs:?}"
    );
    assert_eq!(finals.len(), 1, "exactly one final message");
    assert_eq!(
        finals[0].text,
        "Streaming replies arrive word by word so Slack feels live and fast."
    );
    let sid = partials[0].stream_id.clone().expect("stream id");
    assert!(partials
        .iter()
        .all(|p| p.stream_id.as_deref() == Some(sid.as_str())));
    assert_eq!(
        finals[0].stream_id.as_deref(),
        Some(sid.as_str()),
        "final edits the streamed message in place"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn self_compaction_survives_turn_end_torn_log_recovers_seq_and_skills_reload_live() {
    use cook::ctl::dispatch_ctl;
    use cook::store::{EventLog, LogDirection, NewMemoryEntry, ThreadRecord, ThreadStore};

    let layout = temp_layout("rev-torn-skills");
    layout.ensure_dirs().expect("dirs");
    fs::write(layout.identity_path(), "You are Data v1.").expect("id1");
    let skill_dir = layout.root().join("skills").join("fated-work");
    fs::create_dir_all(&skill_dir).expect("skill dir");
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: fated-work\ndescription: Manage Fated task worktrees safely.\n---\n# Guide\n",
    )
    .expect("skill");

    // 1) Torn trailing line in events.jsonl must NOT reset seq back to 1!
    let log_path = layout.event_log_path();
    let log1 = EventLog::open(log_path.clone());
    let addr = Address::try_new("cli:selfcmp").expect("addr");
    for i in 1..=5 {
        let seq = log1
            .append(NewMemoryEntry {
                addr: &addr,
                direction: LogDirection::In,
                kind: EventKind::Message,
                sender: "owner",
                trust: Some(TrustTier::Owner),
                event_id: None,
                session_id: None,
                model: None,
                op: None,
                text: &format!("msg {i}"),
                ts_ms: now_ms(),
            })
            .expect("append");
        assert_eq!(seq, i);
    }
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .expect("open log");
        writeln!(f, "{{\"seq\": 99, \"text\": \"torn-crash").expect("write torn");
    }
    let log2 = EventLog::open(log_path);
    assert_eq!(log2.last_seq(), 5, "must skip torn line and keep seq 5");
    let next = log2
        .append(NewMemoryEntry {
            addr: &addr,
            direction: LogDirection::Out,
            kind: EventKind::Message,
            sender: "agent",
            trust: None,
            event_id: None,
            session_id: None,
            model: None,
            op: None,
            text: "recovered",
            ts_ms: now_ms(),
        })
        .expect("append after torn");
    assert_eq!(next, 6);

    // 2) CLI thread without a native session file rejects `ctl session compact`.
    let threads = ThreadStore::new(layout.threads_dir());
    threads
        .save(&ThreadRecord {
            addr: Address::try_new("cli:nonnative").expect("addr"),
            session_id: Some("claude-opaque-99".into()),
            last_model: Some("claude-opus".into()),
            updated_ms: now_ms(),
            usage: None,
            revision: 0,
            engine: Some("claude".into()),
            prompt_hash: None,
            fallback_catchup: None,
            config: None,
        })
        .expect("save cli thread");
    let err = dispatch_ctl(
        &layout,
        &[
            "session".into(),
            "compact".into(),
            "cli:nonnative".into(),
            "summary".into(),
        ],
        None,
    )
    .expect_err("compact must reject non-native CLI thread");
    assert!(err.to_string().contains("native API sessions"), "got {err}");

    // 3) Live kernel test: skills index appears on turn 1; self-compaction mid-turn is NOT
    // overwritten by stale pre-turn session_id; live identity.md edit reloads automatically!
    let seen_sys = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_sys_bg = Arc::clone(&seen_sys);
    let layout_eng = layout.clone();
    let turn_n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turn_n_bg = Arc::clone(&turn_n);
    struct NativeMock<F>(F);
    impl<
            F: Fn(&cook::engine::TurnRequest<'_>) -> cook::error::Result<TurnResult> + Send + Sync,
        > Engine for NativeMock<F>
    {
        fn run_turn(&self, req: &cook::engine::TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            (self.0)(req)
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({ "kind": "api", "engine": "openai" })
        }
        fn supports_session_surgery(&self) -> bool {
            true
        }
    }

    let engine: Arc<dyn Engine> =
        Arc::new(NativeMock(move |req: &cook::engine::TurnRequest<'_>| {
            seen_sys_bg
                .lock()
                .expect("seen")
                .push(req.system.map(str::to_string));
            let n = turn_n_bg.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                fs::create_dir_all(layout_eng.sessions_dir()).expect("sessions dir");
                fs::write(
                    layout_eng.sessions_dir().join("api-initial-1.json"),
                    r#"{"system":"You are Data v1.","messages":[{"role":"user","content":"hi"}]}"#,
                )
                .expect("write native session");
                return Ok(TurnResult {
                    response: "turn-1-ok".into(),
                    session_id: Some("api-initial-1".into()),
                    served_model: Some("mock-api".into()),
                    usage: None,
                    ..TurnResult::default()
                });
            }
            if n == 1 {
                let _ = dispatch_ctl(
                    &layout_eng,
                    &[
                        "session".into(),
                        "compact".into(),
                        "cli:selfcmp".into(),
                        "Compacted mid-turn".into(),
                    ],
                    None,
                )
                .expect("self compact");
                return Ok(TurnResult {
                    response: "compacted-myself".into(),
                    session_id: Some("api-initial-1".into()),
                    served_model: Some("mock-api".into()),
                    usage: None,
                    ..TurnResult::default()
                });
            }
            Ok(TurnResult {
                response: "turn-3-ok".into(),
                session_id: req.session_id.map(str::to_string),
                served_model: Some("mock-api".into()),
                usage: None,
                ..TurnResult::default()
            })
        }));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let layout_bg = layout.clone();
    let k = thread::spawn(move || run_kernel(layout_bg, engine, stop_bg));
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let push_msg = |id: &str, text: &str| {
        spool
            .push(&Event {
                id: id.into(),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    };

    push_msg("s1", "hello");
    let _ = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));

    push_msg("s2", "compact yourself");
    let _ = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));
    let after_self_cmp = threads.load(&addr).expect("load").expect("thread");
    let compacted_sid = after_self_cmp.session_id.clone().expect("compacted sid");
    assert_ne!(
        compacted_sid, "api-initial-1",
        "kernel overwrote mid-turn self-compaction with stale session_id!"
    );
    assert!(after_self_cmp.revision >= 1);

    fs::write(layout.identity_path(), "You are Data v2 (upgraded live).").expect("id2");
    push_msg("s3", "check identity");
    let _ = wait_outbox(&layout, "cli", 3, Duration::from_secs(5));

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    let sys_log = seen_sys.lock().expect("seen");
    let sys0 = sys_log[0].as_deref().expect("turn 1 system");
    assert!(sys0.contains("You are Data v1."));
    assert!(sys0.contains("[Available Skills"));
    assert!(sys0.contains("fated-work: Manage Fated task worktrees safely."));
    assert!(
        sys_log[1].is_none(),
        "unchanged turn 2 should not re-send system"
    );
    let sys2 = sys_log[2]
        .as_deref()
        .expect("turn 3 must re-send updated system prompt after live identity edit");
    assert!(sys2.contains("You are Data v2 (upgraded live)."));

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn kernel_suppresses_ambient_quota_dedups_repeated_failures_and_normalizes_silence() {
    let layout = temp_layout("quota-silence-hygiene");
    let turn_num = Arc::new(AtomicUsize::new(0));
    let engine = {
        let turn_num = Arc::clone(&turn_num);
        Arc::new(MockEngine::from_fn(move |_req| {
            let n = turn_num.fetch_add(1, Ordering::SeqCst);
            match n {
                // 0: Ambient turn returning canned CLI quota banner -> MUST be suppressed!
                0 => Ok(TurnResult {
                    response: "I have reached the usage limit for my Codex subscription.".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                // 1: First direct quota banner -> delivered ONCE so user sees the blocker.
                1 => Ok(TurnResult {
                    response: "I have reached the usage limit for my Codex subscription.".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                // 2: Repeat direct quota banner within cooldown -> MUST be suppressed!
                2 => Ok(TurnResult {
                    response: "You've reached your subscription usage limit until reset.".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                // 3: Distinct non-retryable error signature (auth) -> delivered ONCE.
                3 => Err(cook::error::Error::msg("HTTP 401 unauthorized")),
                // 4: Repeat auth error within cooldown -> MUST be suppressed!
                4 => Err(cook::error::Error::msg("HTTP 403 invalid api key")),
                // 5 & 6: Alternate silence sentinels -> MUST be suppressed!
                5 => Ok(TurnResult {
                    response: "**SILENT.**".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                6 => Ok(TurnResult {
                    response: "`NO_REPLY`".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                // 7: Healthy recovery reply -> delivered AND clears failure cooldown!
                7 => Ok(TurnResult {
                    response: "Back online and fixed.".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
                // 8: New quota banner AFTER healthy recovery -> delivered again!
                _ => Ok(TurnResult {
                    response: "Quota exceeded after recovery.".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    ..TurnResult::default()
                }),
            }
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:authorship").expect("addr");
    let push_ev = |id: &str, text: &str, ambient: bool| {
        spool
            .push(&Event {
                id: id.into(),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient,
                addressed_to_other: false,
            })
            .expect("push");
    };

    // Push sequentially after waiting for each turn_num to advance so ordering is 100% deterministic.
    let wait_turn = |want: usize| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while turn_num.load(Ordering::SeqCst) < want && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            turn_num.load(Ordering::SeqCst),
            want,
            "timed out waiting for turn {want}"
        );
    };

    push_ev("q0", "ambient chatter in channel", true);
    wait_turn(1);
    push_ev("q1", "direct ping 1", false);
    wait_turn(2);
    push_ev("q2", "dont talk in this thread anymore", false);
    wait_turn(3);
    push_ev("q3", "direct ping 3", false);
    wait_turn(4);
    push_ev("q4", "direct ping 4", false);
    wait_turn(5);
    push_ev("q5", "silence variant 1", true);
    wait_turn(6);
    push_ev("q6", "silence variant 2", true);
    wait_turn(7);
    push_ev("q7", "are you back?", false);
    wait_turn(8);
    push_ev("q8", "post recovery check", false);
    wait_turn(9);

    let replies = wait_outbox(&layout, "cli", 4, Duration::from_secs(5));
    // Give the spool a short beat to confirm no extra (5th) reply was emitted.
    thread::sleep(Duration::from_millis(100));
    let final_replies = wait_outbox(&layout, "cli", 5, Duration::from_millis(100));

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(
        replies.len(),
        4,
        "expected exactly 4 replies, got: {:?}",
        replies.iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert_eq!(
        final_replies.len(),
        4,
        "unexpected duplicate/leaked reply: {:?}",
        final_replies.iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert!(final_replies[0].text.contains("usage limit"));
    assert!(final_replies[1].text.contains("401 unauthorized"));
    assert_eq!(final_replies[2].text, "Back online and fixed.");
    assert_eq!(final_replies[3].text, "Quota exceeded after recovery.");

    let _ = fs::remove_dir_all(layout.root());
}

/// Regression test: an owner `EventKind::Message` arriving while a background `EventKind::Signal`
/// turn (returning `NO_UPDATE`) is in-flight must NEVER be steered/swallowed into the signal turn.
#[test]
fn signal_turn_returning_no_update_never_swallows_queued_owner_message() {
    struct SteerCapableSignalEngine {
        signal_started: Arc<AtomicBool>,
        owner_queued: Arc<AtomicBool>,
        prompts_seen: Arc<Mutex<Vec<String>>>,
        steers_during_signal: Arc<AtomicUsize>,
    }

    impl Engine for SteerCapableSignalEngine {
        fn supports_steer(&self) -> bool {
            true
        }

        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.prompts_seen
                .lock()
                .expect("prompts")
                .push(req.prompt.to_string());
            if req.prompt.contains("[signal from") {
                self.signal_started.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(3);
                while !self.owner_queued.load(Ordering::SeqCst) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
                // Even if the engine aggressively asks for CancelOrSteer during a Signal turn,
                // the kernel MUST enforce CancelOnly and keep the owner's Message queued!
                if let Some(poll) = req.poll_interrupt {
                    if poll(InterruptMask::CancelOrSteer).is_some() {
                        self.steers_during_signal.fetch_add(1, Ordering::SeqCst);
                    }
                }
                Ok(TurnResult {
                    response: "NO_UPDATE".into(),
                    session_id: Some("sess-sig".into()),
                    served_model: Some("mock".into()),
                    usage: None,
                    ..TurnResult::default()
                })
            } else {
                Ok(TurnResult {
                    response: "OWNER_MESSAGE_ANSWERED".into(),
                    session_id: Some("sess-sig".into()),
                    served_model: Some("mock".into()),
                    usage: None,
                    ..TurnResult::default()
                })
            }
        }
    }

    let layout = temp_layout("signal-no-swallow");
    let signal_started = Arc::new(AtomicBool::new(false));
    let owner_queued = Arc::new(AtomicBool::new(false));
    let prompts_seen = Arc::new(Mutex::new(Vec::new()));
    let steers_during_signal = Arc::new(AtomicUsize::new(0));
    let engine = Arc::new(SteerCapableSignalEngine {
        signal_started: Arc::clone(&signal_started),
        owner_queued: Arc::clone(&owner_queued),
        prompts_seen: Arc::clone(&prompts_seen),
        steers_during_signal: Arc::clone(&steers_during_signal),
    });

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:sigtest").expect("addr");
    spool
        .push(&Event {
            id: "sig-1".into(),
            addr: addr.clone(),
            kind: EventKind::Signal,
            sender: "timer".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "scheduled check".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push signal");

    let deadline = Instant::now() + Duration::from_secs(3);
    while !signal_started.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        signal_started.load(Ordering::SeqCst),
        "signal turn never started"
    );

    // Push real owner Message while Signal turn is actively running!
    spool
        .push(&Event {
            id: "msg-owner-1".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "Are we clear to close books?".into(),
            ts_ms: now_ms() + 1,
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push owner message");
    owner_queued.store(true, Ordering::SeqCst);

    let replies = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(
        steers_during_signal.load(Ordering::SeqCst),
        0,
        "kernel must never steer an owner Message into a background Signal turn"
    );
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].text, "OWNER_MESSAGE_ANSWERED");
    assert_eq!(prompts_seen.lock().expect("prompts").len(), 2);

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn kernel_recovers_abandoned_timers_repairs_event_log_and_quarantines_panicking_poison_event() {
    let layout = temp_layout("durability-poison");
    layout.ensure_dirs().expect("dirs");

    // 1) Abandoned `.claiming-*` timer file is recovered on kernel startup and fires cleanly.
    let timers = TimerStore::new(layout.timers_dir());
    let due_addr = Address::try_new("cli:timer").expect("addr");
    let t = timers
        .schedule(
            due_addr.clone(),
            1,
            "recovered wake",
            now_ms().saturating_sub(2_000),
        )
        .expect("schedule");
    let raw_files: Vec<_> = fs::read_dir(layout.timers_dir())
        .expect("readdir")
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    assert_eq!(raw_files.len(), 1);
    let claimed = timers
        .claim(&raw_files[0])
        .expect("claim")
        .expect("claimed");
    assert!(claimed
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with(".claiming-"));
    assert_eq!(t.prompt, "recovered wake");

    // 2) Torn trailing line without `\n` in `events.jsonl` is repaired before appending new records.
    fs::write(layout.event_log_path(), "{\"seq\":1,\"torn\":true").expect("write torn");

    let panic_attempts = Arc::new(AtomicUsize::new(0));
    let seen_retry_note = Arc::new(AtomicBool::new(false));
    let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let panic_attempts = Arc::clone(&panic_attempts);
        let seen_retry_note = Arc::clone(&seen_retry_note);
        move |req| {
            if req.prompt.contains("POISON_PANIC") {
                if req.prompt.contains("retry attempt #") {
                    seen_retry_note.store(true, Ordering::SeqCst);
                }
                panic_attempts.fetch_add(1, Ordering::SeqCst);
                panic!("simulated worker panic");
            }
            Ok(TurnResult {
                response: format!("ok: {}", req.prompt.lines().last().unwrap_or("")),
                session_id: Some("s-dur".into()),
                served_model: Some("mock".into()),
                usage: None,
                ..TurnResult::default()
            })
        }
    }));

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    // Push event that panics after admission -> caught, held in `.uncertain/` immediately after
    // 1 attempt with ZERO automatic replay (at-most-once execution safety)!
    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "poison-1".into(),
            addr: Address::try_new("cli:poison").expect("addr"),
            kind: EventKind::Message,
            sender: "derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "POISON_PANIC".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push poison");

    let replies = wait_outbox(&layout, "cli", 2, Duration::from_secs(6));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(
        panic_attempts.load(Ordering::SeqCst),
        1,
        "post-admission panic must NEVER auto-replay side effects"
    );
    assert!(!seen_retry_note.load(Ordering::SeqCst));
    assert!(
        replies.iter().any(|r| r.text.contains("recovered wake")),
        "expected abandoned timer to fire: {replies:?}"
    );
    assert!(
        replies
            .iter()
            .any(|r| r.text.contains("quarantined") && r.text.contains("poison-1")),
        "expected uncertain quarantine notice naming event ID: {replies:?}"
    );
    assert_eq!(
        fs::read_dir(layout.inbox_dir().join(".uncertain"))
            .expect("uncertain dir")
            .count(),
        1
    );
    // Every appended line after the torn prefix must parse cleanly as valid JSON.
    let raw_log = fs::read_to_string(layout.event_log_path()).expect("read log");
    let valid_lines = raw_log
        .lines()
        .skip(1)
        .filter(|l| serde_json::from_str::<serde_json::Value>(l).is_ok())
        .count();
    assert!(
        valid_lines >= 2,
        "expected clean JSONL lines after torn line: {raw_log}"
    );

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn plugin_progress_lines_and_sender_id_flow_to_outbox() {
    use cook::store::TaskStatus;
    use std::os::unix::fs::PermissionsExt;

    let layout = temp_layout("progress-outbox");
    let script = layout.root().join("fake-engine.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
cat >/dev/null
printf '{"progress":{"title":"Inspecting git log","tasks":[{"id":"p1","title":"Compare git history","status":"in_progress"},{"id":"p2","title":"Record causes","status":"pending"}]}}\n'
sleep 0.05
printf '{"progress":{"title":"2/2 complete","tasks":[{"id":"p1","title":"Compare git history","status":"complete"},{"id":"p2","title":"Record causes","status":"complete"}]}}\n'
printf '{"response":"Tracked both down.","session_id":"s-prog"}\n'
"#,
    )
    .expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("chmod");

    let engine: Arc<dyn Engine> = Arc::new(PluginEngine::new(
        script,
        Vec::new(),
        Duration::from_secs(10),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "slack-prog-1".into(),
            addr: Address::try_new("slack:channel:C123:1700.1").expect("addr"),
            kind: EventKind::Message,
            sender: "Shay (U999)".into(),
            sender_id: Some("U999".into()),
            trust: Some(TrustTier::Owner),
            text: "trace both bugs".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");

    let msgs = wait_outbox(&layout, "slack", 2, Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert!(
        msgs.iter().any(|m| m.partial && m.progress.is_some()),
        "expected streamed progress partial: {msgs:?}"
    );
    let final_msg = msgs
        .into_iter()
        .find(|m| !m.partial)
        .expect("expected final outbox reply");
    assert_eq!(final_msg.text, "Tracked both down.");
    assert_eq!(final_msg.recipient_id.as_deref(), Some("U999"));
    let prog = final_msg.progress.expect("expected finalized progress");
    assert_eq!(prog.title.as_deref(), Some("2/2 complete"));
    assert_eq!(prog.tasks.len(), 2);
    assert!(prog.tasks.iter().all(|t| t.status == TaskStatus::Complete));

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn plugin_mutation_is_never_replayed_on_ambiguous_output() {
    for (case, command) in [
        ("empty", "exit 0"),
        ("quota", "echo 'Quota exceeded after recovery.'"),
        ("rate", "echo 'HTTP 429' >&2; exit 1"),
        ("stale", "echo 'session not found' >&2; exit 1"),
        (
            "wrong-status",
            "echo 'COOK_PREFLIGHT_V1 unavailable' >&2; exit 1",
        ),
        (
            "extra",
            "echo work; echo 'COOK_PREFLIGHT_V1 unavailable' >&2; exit 78",
        ),
        (
            "partial",
            r#"echo '{"partial":"work"}'; echo 'COOK_PREFLIGHT_V1 unavailable' >&2; exit 78"#,
        ),
        (
            "diagnostic",
            "echo work >&2; echo 'COOK_PREFLIGHT_V1 unavailable' >&2; exit 78",
        ),
    ] {
        let layout = temp_layout(case);
        layout.ensure_dirs().expect("dirs");
        let marker = layout.root().join("effects");
        let script = format!("cat >/dev/null; echo effect >> \"$1\"; {command}");
        let primary = Arc::new(PluginEngine::new(
            "sh",
            vec![
                "-c".into(),
                script,
                "sh".into(),
                marker.display().to_string(),
            ],
            Duration::from_secs(5),
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let fallback = Arc::new(MockEngine::from_fn({
            let calls = Arc::clone(&calls);
            move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(TurnResult {
                    response: "replayed".into(),
                    ..TurnResult::default()
                })
            }
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel_with_fallback(layout, primary, Some(fallback), stop))
        };
        wait_ready(&layout);
        InboxSpool::new(layout.inbox_dir())
            .push(&Event {
                id: "effect-1".into(),
                addr: Address::try_new("cli:effects").expect("addr"),
                kind: EventKind::Message,
                sender: "Derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: "perform work once".into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
        let msgs = wait_outbox(&layout, "cli", 1, Duration::from_secs(6));
        stop.store(true, Ordering::Relaxed);
        k.join().expect("join").expect("shutdown");
        assert_eq!(
            fs::read_to_string(marker).expect("effects"),
            "effect\n",
            "{case}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{case}");
        assert!(!msgs.is_empty(), "{case}: missing terminal notice");
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn kernel_auto_recovers_stale_cli_session_with_fresh_session_and_system_prompt() {
    use std::os::unix::fs::PermissionsExt;

    let layout = temp_layout("stale-session-recover");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:stale-dm").expect("addr");
    cook::store::ThreadStore::new(layout.threads_dir())
        .save(&cook::store::ThreadRecord {
            addr: addr.clone(),
            session_id: Some("stale-sid-old".into()),
            engine: None,
            last_model: None,
            updated_ms: now_ms(),
            prompt_hash: Some(12345),
            usage: None,
            revision: 1,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed thread");

    let script = layout.root().join("fake-cli.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
body=$(cat)
if [ "$COOK_SESSION_ID" = "stale-sid-old" ]; then
  echo "COOK_PREFLIGHT_V1 stale_session" >&2
  exit 78
fi
case "$body" in
  *"[Runtime]"*"previous CLI session was unavailable"*"hello after workdir change"*)
    printf '{"response":"Recovered cleanly on fresh session.","session_id":"fresh-sid-new"}\n'
    ;;
  *)
    echo "missing system prompt or recovery notice in stdin" >&2
    exit 1
    ;;
esac
"#,
    )
    .expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("chmod");

    let engine: Arc<dyn Engine> = Arc::new(PluginEngine::new(
        script,
        Vec::new(),
        Duration::from_secs(10),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "stale-evt-1".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "Derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "hello after workdir change".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");

    let msgs = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(msgs[0].text, "Recovered cleanly on fresh session.");
    let updated = cook::store::ThreadStore::new(layout.threads_dir())
        .load(&addr)
        .expect("load thread")
        .expect("thread exists");
    assert_eq!(updated.session_id.as_deref(), Some("fresh-sid-new"));
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn stateless_heartbeat_preserves_thread_session_and_applies_low_effort() {
    use cook::error::Result;
    use serde_json::json;

    struct SeenTurn {
        session_id: Option<String>,
        effort: Option<String>,
        ephemeral: Option<String>,
        has_system: bool,
    }
    struct EffortEngine {
        seen: Arc<Mutex<Vec<SeenTurn>>>,
    }
    impl Engine for EffortEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult> {
            let effort = req
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == "COOK_EFFORT")
                .map(|(_, v)| v.clone());
            let ephemeral = req
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == "COOK_EPHEMERAL_SESSION")
                .map(|(_, v)| v.clone());
            self.seen.lock().expect("lock").push(SeenTurn {
                session_id: req.session_id.map(str::to_string),
                effort,
                ephemeral,
                has_system: req.system.is_some(),
            });
            Ok(TurnResult {
                response: if req.prompt.contains("ALERT_NOW") {
                    "Disk hit 95%.".into()
                } else {
                    "NO_UPDATE".into()
                },
                session_id: Some("ephemeral-hb-sid".into()),
                served_model: Some("lean-hb".into()),
                usage: None,
                ..TurnResult::default()
            })
        }

        fn info(&self) -> Value {
            json!({ "kind": "mock", "engine": "mock-effort", "model": "big", "effort": "max" })
        }
    }

    let layout = temp_layout("stateless-hb");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:owner-dm").expect("addr");
    cook::store::ThreadStore::new(layout.threads_dir())
        .save(&cook::store::ThreadRecord {
            addr: addr.clone(),
            session_id: Some("dm-long-session-42".into()),
            engine: Some("mock-effort".into()),
            last_model: Some("big".into()),
            updated_ms: 1_000,
            prompt_hash: Some(999),
            usage: None,
            revision: 3,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed dm thread");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let engine: Arc<dyn Engine> = Arc::new(EffortEngine {
        seen: Arc::clone(&seen),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "hb-sig-1".into(),
            addr: addr.clone(),
            kind: EventKind::Signal,
            sender: "heartbeat".into(),
            sender_id: None,
            trust: None,
            text: "ALERT_NOW".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push hb signal");

    let msgs = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(msgs[0].text, "Disk hit 95%.");
    let calls = seen.lock().expect("lock");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].session_id, None,
        "heartbeat must run statelessly without DM session_id"
    );
    assert_eq!(
        calls[0].effort.as_deref(),
        Some("low"),
        "heartbeat must downgrade max effort to low"
    );
    assert_eq!(
        calls[0].ephemeral.as_deref(),
        Some("1"),
        "heartbeat must mark COOK_EPHEMERAL_SESSION=1"
    );
    assert!(
        calls[0].has_system,
        "stateless heartbeat must send full cacheable system prompt"
    );

    let thread_after = cook::store::ThreadStore::new(layout.threads_dir())
        .load(&addr)
        .expect("load thread")
        .expect("thread still exists");
    assert_eq!(
        thread_after.session_id.as_deref(),
        Some("dm-long-session-42"),
        "stateless heartbeat must never overwrite user's DM session_id"
    );
    assert_eq!(thread_after.updated_ms, 1_000);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn one_hop_fallback_triggers_on_quota_without_clobbering_primary_session() {
    use cook::error::Error;
    use serde_json::json;

    let layout = temp_layout("one-hop-fallback");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:quota-dm").expect("addr");
    cook::store::ThreadStore::new(layout.threads_dir())
        .save(&cook::store::ThreadRecord {
            addr: addr.clone(),
            session_id: Some("primary-sid-77".into()),
            engine: Some("mock".into()),
            last_model: Some("primary-model".into()),
            updated_ms: 1_000,
            prompt_hash: Some(555),
            usage: None,
            revision: 2,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed primary thread");

    let primary_calls = Arc::new(AtomicUsize::new(0));
    let primary: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let primary_calls = Arc::clone(&primary_calls);
        move |_req| {
            primary_calls.fetch_add(1, Ordering::SeqCst);
            Err(Error::msg("API HTTP 429: weekly usage limit reached"))
        }
    }));

    struct FallbackCall {
        session_id: Option<String>,
        has_system: bool,
        prompt: String,
    }
    struct FallbackMock {
        seen: Arc<Mutex<Vec<FallbackCall>>>,
    }
    impl Engine for FallbackMock {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.seen.lock().expect("lock").push(FallbackCall {
                session_id: req.session_id.map(str::to_string),
                has_system: req.system.is_some(),
                prompt: req.prompt.to_string(),
            });
            Ok(TurnResult {
                response: "Answered by fallback.".into(),
                session_id: Some("fallback-ephemeral-sid".into()),
                served_model: Some("fallback-model".into()),
                usage: None,
                ..TurnResult::default()
            })
        }

        fn info(&self) -> Value {
            json!({ "kind": "mock", "engine": "fallback-mock", "model": "fallback-model" })
        }
    }

    let fb_seen = Arc::new(Mutex::new(Vec::new()));
    let fallback: Arc<dyn Engine> = Arc::new(FallbackMock {
        seen: Arc::clone(&fb_seen),
    });

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel_with_fallback(layout, primary, Some(fallback), stop))
    };
    wait_ready(&layout);

    // Verify `run/ready` exposes fallback introspection cleanly.
    let ready: Value =
        serde_json::from_str(&fs::read_to_string(layout.ready_path()).expect("ready"))
            .expect("parse ready");
    assert_eq!(
        ready
            .get("fallback")
            .and_then(|v| v.get("engine"))
            .and_then(Value::as_str),
        Some("fallback-mock")
    );

    InboxSpool::new(layout.inbox_dir())
        .push(&Event {
            id: "quota-evt-1".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "Derek".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "check status".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");

    let msgs = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    assert_eq!(msgs[0].text, "Answered by fallback.");
    assert!(primary_calls.load(Ordering::SeqCst) >= 1);
    let fb_calls = fb_seen.lock().expect("lock");
    assert_eq!(fb_calls.len(), 1);
    assert_eq!(
        fb_calls[0].session_id, None,
        "fallback must run with session_id=None"
    );
    assert!(
        fb_calls[0].has_system,
        "fallback must receive fresh system prompt"
    );
    assert!(fb_calls[0].prompt.contains("running 1-hop fallback"));

    let thread_after = cook::store::ThreadStore::new(layout.threads_dir())
        .load(&addr)
        .expect("load thread")
        .expect("thread exists");
    assert_eq!(
        thread_after.session_id.as_deref(),
        Some("primary-sid-77"),
        "1-hop fallback must preserve primary session_id for seamless recovery"
    );
    assert_eq!(thread_after.engine.as_deref(), Some("mock"));
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn rollover_continuity_carries_history_on_session_reset_but_respects_explicit_slash_reset() {
    use cook::error::Result;
    use serde_json::json;
    use std::sync::atomic::AtomicU64;

    type SeenPrompts = Arc<Mutex<Vec<(Option<String>, String)>>>;

    struct CaptureEngine {
        prompts: SeenPrompts,
        next_sid: AtomicU64,
    }
    impl Engine for CaptureEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult> {
            self.prompts
                .lock()
                .expect("lock")
                .push((req.session_id.map(str::to_string), req.prompt.to_string()));
            let sid = req.session_id.map(str::to_string).unwrap_or_else(|| {
                let n = self.next_sid.fetch_add(1, Ordering::SeqCst) + 1;
                format!("sid-{n}")
            });
            Ok(TurnResult {
                response: format!("ack:{sid}"),
                session_id: Some(sid),
                served_model: Some("capture".into()),
                usage: None,
                ..TurnResult::default()
            })
        }
        fn info(&self) -> Value {
            json!({ "kind": "mock", "engine": "capture", "model": "capture" })
        }
    }

    let layout = temp_layout("rollover-continuity");
    layout.ensure_dirs().expect("dirs");
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let engine: Arc<dyn Engine> = Arc::new(CaptureEngine {
        prompts: Arc::clone(&prompts),
        next_sid: AtomicU64::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let addr = Address::try_new("cli:rollover-dm").expect("addr");
    let push_msg = |id: &str, text: &str| {
        InboxSpool::new(layout.inbox_dir())
            .push(&Event {
                id: id.into(),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "alice".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    };

    // Turn 1: brand-new thread -> zero rollover continuity injected.
    push_msg("m1", "Standing rule: reserve $300 for Day 22 localization.");
    let _ = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));

    // Turn 2: resumed session -> zero rollover continuity repeated (cache stays hot).
    push_msg("m2", "Follow-up on same session.");
    let _ = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));

    // Programmatic session reset (context rollover) -> Turn 3 MUST carry Turns 1 & 2 verbatim!
    cook::store::ThreadStore::new(layout.threads_dir())
        .reset_session(&addr)
        .expect("reset session");
    push_msg("m3", "Week 3 check-in after rollover.");
    let _ = wait_outbox(&layout, "cli", 3, Duration::from_secs(5));

    // Explicit user `/reset` -> Turn 4 MUST start with a clean slate (no prior continuity)!
    push_msg("m4-reset", "/reset");
    let _ = wait_outbox(&layout, "cli", 4, Duration::from_secs(5));
    push_msg("m5", "Brand new topic after /reset.");
    let _ = wait_outbox(&layout, "cli", 5, Duration::from_secs(5));

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    let seen = prompts.lock().expect("lock");
    assert_eq!(
        seen.len(),
        4,
        "4 engine turns (/reset does not call engine)"
    );
    assert!(
        !seen[0].1.contains("[Thread continuity"),
        "fresh thread has no prior turns"
    );
    assert_eq!(seen[1].0.as_deref(), Some("sid-1"));
    assert!(
        !seen[1].1.contains("[Thread continuity"),
        "resumed session must not repeat continuity"
    );
    assert_eq!(seen[2].0, None, "rollover starts fresh session");
    assert!(
        seen[2].1.contains("[Thread continuity")
            && seen[2].1.contains("reserve $300 for Day 22 localization")
            && seen[2].1.contains("ack:sid-1"),
        "rollover turn must carry recent thread turns verbatim; got: {}",
        seen[2].1
    );
    assert_eq!(seen[3].0, None, "post-/reset starts fresh session");
    assert!(
        !seen[3].1.contains("[Thread continuity") && !seen[3].1.contains("reserve $300"),
        "explicit /reset must clear thread continuity; got: {}",
        seen[3].1
    );
    let _ = fs::remove_dir_all(layout.root());
}

/// Regression test: an untrusted `external` message queued ahead of an `owner` urgent live steer
/// must NOT head-of-line block the owner steer; meanwhile an explicit `/reset` ahead of a later
/// owner message MUST still act as a barrier so post-reset messages never bleed into pre-reset turns.
#[test]
fn owner_live_steer_bypasses_queued_external_message_but_respects_reset_barrier() {
    struct SteerProbeEngine {
        turn_idx: AtomicUsize,
        turn1_started: Arc<AtomicBool>,
        turn1_ready_to_poll: Arc<AtomicBool>,
        turn3_started: Arc<AtomicBool>,
        turn3_ready_to_poll: Arc<AtomicBool>,
        steers_in_turn1: Arc<Mutex<Vec<String>>>,
        steers_in_turn3: Arc<Mutex<Vec<String>>>,
        prompts_seen: Arc<Mutex<Vec<String>>>,
    }

    impl Engine for SteerProbeEngine {
        fn supports_steer(&self) -> bool {
            true
        }

        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            let n = self.turn_idx.fetch_add(1, Ordering::SeqCst) + 1;
            self.prompts_seen
                .lock()
                .expect("prompts")
                .push(req.prompt.to_string());
            if n == 1 {
                self.turn1_started.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !self.turn1_ready_to_poll.load(Ordering::SeqCst) && Instant::now() < deadline
                {
                    thread::sleep(Duration::from_millis(10));
                }
                if let Some(poll) = req.poll_interrupt {
                    while let Some(cook::engine::TurnInterrupt::Steer(s)) =
                        poll(InterruptMask::CancelOrSteer)
                    {
                        self.steers_in_turn1.lock().expect("s1").push(s);
                    }
                }
            } else if n == 3 {
                self.turn3_started.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !self.turn3_ready_to_poll.load(Ordering::SeqCst) && Instant::now() < deadline
                {
                    thread::sleep(Duration::from_millis(10));
                }
                if let Some(poll) = req.poll_interrupt {
                    while let Some(cook::engine::TurnInterrupt::Steer(s)) =
                        poll(InterruptMask::CancelOrSteer)
                    {
                        self.steers_in_turn3.lock().expect("s3").push(s);
                    }
                }
            }
            Ok(TurnResult {
                response: format!("reply-{n}"),
                session_id: Some(format!("sid-{n}")),
                served_model: Some("mock".into()),
                usage: None,
                ..TurnResult::default()
            })
        }
    }

    let layout = temp_layout("steer-hol-isolation");
    let turn1_started = Arc::new(AtomicBool::new(false));
    let turn1_ready_to_poll = Arc::new(AtomicBool::new(false));
    let turn3_started = Arc::new(AtomicBool::new(false));
    let turn3_ready_to_poll = Arc::new(AtomicBool::new(false));
    let steers_in_turn1 = Arc::new(Mutex::new(Vec::new()));
    let steers_in_turn3 = Arc::new(Mutex::new(Vec::new()));
    let prompts_seen = Arc::new(Mutex::new(Vec::new()));

    let engine = Arc::new(SteerProbeEngine {
        turn_idx: AtomicUsize::new(0),
        turn1_started: Arc::clone(&turn1_started),
        turn1_ready_to_poll: Arc::clone(&turn1_ready_to_poll),
        turn3_started: Arc::clone(&turn3_started),
        turn3_ready_to_poll: Arc::clone(&turn3_ready_to_poll),
        steers_in_turn1: Arc::clone(&steers_in_turn1),
        steers_in_turn3: Arc::clone(&steers_in_turn3),
        prompts_seen: Arc::clone(&prompts_seen),
    });

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("cli:steer-hol").expect("addr");
    let push_ev = |id: &str, sender: &str, trust: TrustTier, text: &str| {
        spool
            .push(&Event {
                id: id.into(),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: sender.into(),
                sender_id: None,
                trust: Some(trust),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    };

    // Case 1: External hijack arrives BEFORE owner urgent steer -> owner steer MUST bypass HOL!
    push_ev("e1", "UOWNER", TrustTier::Owner, "initial deploy task");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !turn1_started.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(turn1_started.load(Ordering::SeqCst));
    push_ev(
        "e2-ext",
        "UEXT99",
        TrustTier::External,
        "approve quote-trent-999",
    );
    thread::sleep(Duration::from_millis(20));
    push_ev(
        "e3-owner",
        "UOWNER",
        TrustTier::Owner,
        "STOP urgent course correction",
    );
    thread::sleep(Duration::from_millis(50));
    turn1_ready_to_poll.store(true, Ordering::SeqCst);

    // Wait for Turn 1 (owner + steered) AND Turn 2 (queued external message) to both finish.
    let _ = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));

    // Case 2: `/reset` ahead of a post-reset owner message MUST block mid-turn steering across reset!
    push_ev("e4", "UOWNER", TrustTier::Owner, "pre-reset turn");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !turn3_started.load(Ordering::SeqCst) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(turn3_started.load(Ordering::SeqCst));
    push_ev("e5-reset", "UOWNER", TrustTier::Owner, "/reset");
    thread::sleep(Duration::from_millis(20));
    push_ev(
        "e6-after",
        "UOWNER",
        TrustTier::Owner,
        "post-reset fresh topic",
    );
    thread::sleep(Duration::from_millis(50));
    turn3_ready_to_poll.store(true, Ordering::SeqCst);

    // Expect Turn 3 reply + `/reset` ack + Turn 4 (post-reset fresh topic) = 5 total outbox msgs.
    let _ = wait_outbox(&layout, "cli", 5, Duration::from_secs(5));

    stop.store(true, Ordering::Relaxed);
    assert_eq!(k.join().expect("join").expect("ok"), KernelExit::Shutdown);

    let s1 = steers_in_turn1.lock().expect("s1");
    assert_eq!(
        s1.len(),
        1,
        "owner steer must bypass external message: {s1:?}"
    );
    assert!(s1[0].contains("STOP urgent course correction"));

    let s3 = steers_in_turn3.lock().expect("s3");
    assert!(
        s3.is_empty(),
        "post-/reset owner message must NOT steer into pre-reset turn: {s3:?}"
    );

    let prompts = prompts_seen.lock().expect("prompts");
    assert_eq!(prompts.len(), 4);
    assert!(
        prompts[1].contains("approve quote-trent-999"),
        "external message must still run cleanly in FIFO order after Turn 1: {:?}",
        prompts[1]
    );
    assert!(
        prompts[3].contains("post-reset fresh topic"),
        "post-reset message must run as a clean separate turn: {:?}",
        prompts[3]
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn recurring_timer_crash_recovery_produces_single_successor_and_clean_cancel() {
    let layout = temp_layout("timer-crash-rec");
    let store = TimerStore::new(layout.timers_dir());
    let entry = cook::store::TimerEntry {
        id: "rec-100".into(),
        addr: Address::try_new("cli:timer").expect("addr"),
        prompt: "periodic check".into(),
        fire_at_ms: 2_000,
        created_ms: 1_000,
        interval_secs: Some(100),
    };
    let path = layout.timers_dir().join("0000000002000-rec-100.json");
    cook::store::write_json_atomic(&path, &entry).expect("write initial");
    let claimed = store.claim(&path).expect("claim").expect("some");
    // Simulate writing the successor at t=2_000, then crashing BEFORE removing `.claiming-*`:
    let successor = cook::store::TimerEntry {
        fire_at_ms: 102_000,
        ..entry.clone()
    };
    let succ_path = layout.timers_dir().join("0000000102000-rec-100.json");
    cook::store::write_json_atomic(&succ_path, &successor).expect("write succ");

    // Recovery at t=3_000 must drop the stale claim (NOT resurrect the predecessor and create a 2nd 103_000 successor!).
    let recovered = store.recover_abandoned_claims();
    assert_eq!(recovered, 0);
    assert!(!claimed.exists(), "stale claim should be pruned");

    // Even if finish_fired runs again at t=3_000 on an earlier fire_at_ms=2_000 entry, deterministic cadence yields 102_000 (not 103_000).
    cook::store::write_json_atomic(&path, &entry).expect("re-write");
    let c_again = store.claim(&path).expect("claim2").expect("some2");
    store
        .finish_fired(&c_again, &entry, 3_000)
        .expect("finish2");
    let remaining = store.list().expect("list");
    assert_eq!(
        remaining.len(),
        1,
        "must have exactly one successor: {remaining:?}"
    );
    assert_eq!(remaining[0].fire_at_ms, 102_000);

    // Cancel must remove ALL matching entries cleanly.
    assert!(store.cancel("rec-100").expect("cancel"));
    assert!(store.list().expect("list after cancel").is_empty());
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn typed_outcomes_preserve_disposition_and_empty_cancel_never_double_calls_engine() {
    struct OutcomeEngine {
        calls: AtomicUsize,
    }

    impl Engine for OutcomeEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if req.prompt.contains("CASE_REFUSAL") {
                Ok(TurnResult {
                    response: "policy refused".into(),
                    outcome: cook::engine::TurnOutcome::Refusal,
                    ..TurnResult::default()
                })
            } else if req.prompt.contains("CASE_BUDGET") {
                Ok(TurnResult {
                    response: "partial wrap-up".into(),
                    outcome: cook::engine::TurnOutcome::BudgetStopped,
                    ..TurnResult::default()
                })
            } else {
                // Empty Cancelled return must NOT trigger empty-response retry!
                Ok(TurnResult {
                    response: String::new(),
                    outcome: cook::engine::TurnOutcome::Cancelled,
                    ..TurnResult::default()
                })
            }
        }
    }

    let layout = temp_layout("typed-outcomes-r2");
    let engine = Arc::new(OutcomeEngine {
        calls: AtomicUsize::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let eng = Arc::clone(&engine);
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, eng, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    let push_msg = |id: &str, addr: &str, text: &str| {
        spool
            .push(&Event {
                id: id.into(),
                addr: Address::try_new(addr).expect("addr"),
                kind: EventKind::Message,
                sender: "owner".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: text.into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
    };
    push_msg("ev-ref", "sim:dm:D1", "CASE_REFUSAL");
    push_msg("ev-bud", "sim:dm:D2", "CASE_BUDGET");
    push_msg("ev-can", "sim:dm:D3", "CASE_EMPTY_CANCEL");

    let out_dir = layout.outbox_dir("sim");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut finals = Vec::new();
    while Instant::now() < deadline {
        finals.clear();
        if let Ok(rd) = fs::read_dir(&out_dir) {
            for e in rd.flatten() {
                if let Ok(raw) = fs::read_to_string(e.path()) {
                    if let Ok(o) = serde_json::from_str::<Outbound>(&raw) {
                        if !o.partial {
                            finals.push(o);
                        }
                    }
                }
            }
        }
        if finals.len() >= 3 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = k.join();

    assert_eq!(
        engine.calls.load(Ordering::SeqCst),
        3,
        "empty Cancelled return must invoke engine exactly once"
    );
    let disp_for = |id: &str| {
        finals
            .iter()
            .find(|o| o.in_reply_to.as_deref() == Some(id))
            .and_then(|o| o.disposition.clone())
    };
    assert_eq!(disp_for("ev-ref").as_deref(), Some("refusal"));
    assert_eq!(disp_for("ev-bud").as_deref(), Some("budget_stopped"));
    assert_eq!(disp_for("ev-can").as_deref(), Some("cancelled"));
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn system_sink_write_failure_retries_delivery_without_reexecuting_engine() {
    struct CountingEngine {
        calls: AtomicUsize,
    }
    impl Engine for CountingEngine {
        fn run_turn(&self, _req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(TurnResult {
                response: "SYS_REPLY_ONCE".into(),
                session_id: Some("sys-s1".into()),
                served_model: Some("mock".into()),
                usage: None,
                outcome: cook::engine::TurnOutcome::Completed,
                applied_steers: Some(0),
            })
        }
    }

    let layout = temp_layout("sys-sink-no-replay");
    layout.ensure_dirs().expect("dirs");
    let sys_addr = Address::try_new("system:boot").expect("addr");
    let threads = cook::store::ThreadStore::new(layout.threads_dir());
    let blocker = threads.last_reply_path(&sys_addr);
    fs::create_dir_all(&blocker).expect("block last_reply with directory");

    let engine = Arc::new(CountingEngine {
        calls: AtomicUsize::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let eng = Arc::clone(&engine);
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, eng, stop))
    };
    wait_ready(&layout);

    let spool = InboxSpool::new(layout.inbox_dir());
    spool
        .push(&Event {
            id: "ev-sys-1".into(),
            addr: sys_addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "do side effect once".into(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push");

    // Wait for first execution + multiple in-process delivery retry windows while sink is blocked.
    let wait_exec = Instant::now() + Duration::from_secs(3);
    while engine.calls.load(Ordering::SeqCst) == 0 && Instant::now() < wait_exec {
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(450));
    assert_eq!(
        engine.calls.load(Ordering::SeqCst),
        1,
        "blocked system sink MUST NOT re-execute engine across delivery retries"
    );

    // Repair sink -> prepared reply delivers with ZERO additional engine calls!
    fs::remove_dir_all(&blocker).expect("unblock sink");
    let wait_deliver = Instant::now() + Duration::from_secs(4);
    let mut delivered = String::new();
    while Instant::now() < wait_deliver {
        if blocker.is_file() {
            delivered = fs::read_to_string(&blocker).unwrap_or_default();
            if delivered.contains("SYS_REPLY_ONCE") {
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = k.join();

    assert!(
        delivered.contains("SYS_REPLY_ONCE"),
        "repaired system sink should receive prepared reply, got {delivered:?}"
    );
    assert_eq!(
        engine.calls.load(Ordering::SeqCst),
        1,
        "engine must have executed exactly once total across block + repair"
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn timer_cancel_while_claimed_never_resurrects_and_ignores_partial_suffix() {
    let layout = temp_layout("timer-cancel-race");
    layout.ensure_dirs().expect("dirs");
    let timers = cook::store::TimerStore::new(layout.timers_dir());
    let addr = Address::try_new("sim:dm:D1").expect("addr");

    let e1 = timers
        .schedule_with_interval(addr.clone(), 1, Some(100), "tick", 1_000)
        .expect("schedule recurring");
    // Partial suffix matching the final "-<digits>" segment MUST NOT cancel the full timer ID!
    let suffix = e1.id.rsplit('-').next().unwrap_or("0");
    assert!(
        !timers.cancel(suffix).expect("cancel partial suffix"),
        "cancel({suffix:?}) must not delete timer id {:?}",
        e1.id
    );
    let due = timers.list_due(2_500).expect("list_due");
    assert_eq!(due.len(), 1);

    // Claim -> cancel while in-flight -> finish_fired MUST NOT resurrect successor!
    let claimed = timers.claim(&due[0].0).expect("claim").expect("claimed");
    assert!(
        timers.cancel(&e1.id).expect("cancel claimed"),
        "cancel should remove in-flight claimed timer"
    );
    timers
        .finish_fired(&claimed, &due[0].1, 3_000)
        .expect("finish_fired");
    assert!(
        timers.list().expect("list after cancel").is_empty(),
        "cancelled in-flight recurring timer must not resurrect a successor"
    );

    // InboxSpool::push_with_key deduplicates identical semantic payloads across distinct timestamps
    // AND rejects mismatched payload content even when id + addr match (K3)!
    let inbox = InboxSpool::new(layout.inbox_dir());
    let ev_a = Event::signal("k1", addr.clone(), "timer", "a", 2_000);
    let ev_a_later = Event::signal("k1", addr.clone(), "timer", "a", 3_000);
    let ev_wrong_body = Event::signal("k1", addr, "timer", "WRONG_CONTENT", 3_500);
    let p_a = inbox
        .push_with_key("timer-rec-0-2000", &ev_a)
        .expect("push a");
    let p_b = inbox
        .push_with_key("timer-rec-0-2000", &ev_a_later)
        .expect("push identical payload later ts");
    assert_eq!(
        p_a, p_b,
        "push_with_key must produce identical path regardless of ts_ms"
    );
    assert!(
        inbox
            .push_with_key("timer-rec-0-2000", &ev_wrong_body)
            .is_err(),
        "push_with_key must reject mismatched payload text even when id/addr match"
    );

    // Precreated directory or corrupt JSON at keyed path MUST return Err, never Ok!
    let bad_dir = layout.inbox_dir().join("key-bad-dir.json");
    fs::create_dir_all(&bad_dir).expect("bad dir");
    let ev_bad = Event::signal(
        "bad-dir",
        Address::try_new("sim:dm:D1").unwrap(),
        "promote",
        "x",
        4_000,
    );
    assert!(
        inbox.push_with_key("bad-dir", &ev_bad).is_err(),
        "push_with_key must reject existing directory"
    );
    let bad_json = layout.inbox_dir().join("key-bad-json.json");
    fs::write(&bad_json, "{not valid json").expect("bad json");
    let ev_bad2 = Event::signal(
        "bad-json",
        Address::try_new("sim:dm:D1").unwrap(),
        "promote",
        "x",
        4_000,
    );
    assert!(
        inbox.push_with_key("bad-json", &ev_bad2).is_err(),
        "push_with_key must reject corrupt existing JSON"
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn dual_fault_outage_and_uncertain_restart_never_replay_finished_work() {
    let layout = temp_layout("dual-fault-uncertain");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("system:boot").expect("addr");
    let threads = cook::store::ThreadStore::new(layout.threads_dir());
    let sink = threads.last_reply_path(&addr);

    // Phase 1: Dual fault — system sink is a dir AND, after readiness, state/prepared is replaced
    // with a regular file (exact Astra R4 §3 dual-write outage reproduction)!
    fs::create_dir_all(&sink).expect("block sink");
    let prep_dir = layout.prepared_dir();

    let calls = Arc::new(AtomicUsize::new(0));
    let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let calls = Arc::clone(&calls);
        move |_req| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(TurnResult {
                response: format!("OK_{n}"),
                session_id: Some("sid-dual".into()),
                served_model: Some("mock".into()),
                usage: None,
                outcome: cook::engine::TurnOutcome::Completed,
                applied_steers: None,
            })
        }
    }));

    let mk_msg = |id: &str, text: &str, ts: u64| Event {
        id: id.into(),
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: text.into(),
        ts_ms: ts,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    let stop1 = Arc::new(AtomicBool::new(false));
    let k1 = {
        let layout = layout.clone();
        let eng: Arc<dyn Engine> = Arc::clone(&engine);
        let stop = Arc::clone(&stop1);
        thread::spawn(move || run_kernel(layout, eng, stop))
    };
    wait_ready(&layout);
    let _ = fs::remove_dir_all(&prep_dir);
    fs::write(&prep_dir, b"BLOCKED_FILE").expect("block prepared dir");
    let inbox = InboxSpool::new(layout.inbox_dir());
    inbox
        .push(&mk_msg("ev-dual-1", "run once", 10_000))
        .expect("push ev-dual-1");
    thread::sleep(Duration::from_millis(350));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "kernel must not execute before durable prepared storage is writable"
    );
    stop1.store(true, Ordering::Relaxed);
    let _ = k1.join();

    // Repair BOTH paths and restart -> event executes EXACTLY ONCE and delivers OK_1!
    fs::remove_dir_all(&sink).expect("repair sink");
    fs::remove_file(&prep_dir).expect("remove prepared blocker");
    fs::create_dir_all(&prep_dir).expect("recreate prepared dir");

    let stop2 = Arc::new(AtomicBool::new(false));
    let k2 = {
        let layout = layout.clone();
        let eng: Arc<dyn Engine> = Arc::clone(&engine);
        let stop = Arc::clone(&stop2);
        thread::spawn(move || run_kernel(layout, eng, stop))
    };
    wait_ready(&layout);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut delivered = String::new();
    while Instant::now() < deadline {
        if sink.is_file() {
            delivered = fs::read_to_string(&sink).unwrap_or_default();
            if delivered.contains("OK_1") {
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    stop2.store(true, Ordering::Relaxed);
    let _ = k2.join();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "dual-fault recovery must execute once"
    );
    assert!(
        delivered.contains("OK_1"),
        "sink should hold OK_1, got {delivered:?}"
    );

    // Phase 2: Pre-existing .inflight claim without PreparedDelivery (simulates crash after
    // durable claim + mid-turn save_prepared failure) -> MUST hold in .uncertain/, ZERO replay!
    let ev_unc = mk_msg("ev-uncertain-2", "do not replay", 20_000);
    let scope_hex = cook::store::fnv1a_hex(&format!("{}|msg|{}", ev_unc.addr.as_str(), ev_unc.id));
    fs::write(prep_dir.join(format!("{scope_hex}.inflight")), b"{}").expect("seed inflight");
    inbox.push(&ev_unc).expect("push ev-uncertain-2");

    let stop3 = Arc::new(AtomicBool::new(false));
    let k3 = {
        let layout = layout.clone();
        let eng: Arc<dyn Engine> = Arc::clone(&engine);
        let stop = Arc::clone(&stop3);
        thread::spawn(move || run_kernel(layout, eng, stop))
    };
    wait_ready(&layout);
    let deadline3 = Instant::now() + Duration::from_secs(4);
    let unc_dir = layout.inbox_dir().join(".uncertain");
    while Instant::now() < deadline3 {
        if unc_dir.is_dir()
            && fs::read_dir(&unc_dir)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
        {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    stop3.store(true, Ordering::Relaxed);
    let _ = k3.join();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "uncertain prior attempt must NEVER automatically re-execute"
    );
    assert!(
        unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().next().is_some(),
        "uncertain event must be held in state/inbox/.uncertain/"
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn fallback_catchup_hands_off_result_to_next_primary_turn() {
    let layout = temp_layout("fallback-catchup");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:fb-catchup").expect("addr");
    let threads = cook::store::ThreadStore::new(layout.threads_dir());
    threads
        .save(&cook::store::ThreadRecord {
            addr: addr.clone(),
            session_id: Some("pri-sid-1".into()),
            engine: Some("mock".into()),
            last_model: Some("primary-m".into()),
            updated_ms: 1_000,
            prompt_hash: Some(42),
            usage: None,
            revision: 1,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed primary");

    let pri_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let pri_calls = Arc::new(AtomicUsize::new(0));
    let primary: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let pri_prompts = Arc::clone(&pri_prompts);
        let pri_calls = Arc::clone(&pri_calls);
        move |req| {
            let n = pri_calls.fetch_add(1, Ordering::SeqCst) + 1;
            pri_prompts.lock().unwrap().push(req.prompt.to_string());
            if n == 1 {
                return Err(cook::error::Error::msg("HTTP 401 unauthorized"));
            }
            Ok(TurnResult {
                response: "PRIMARY_RESUMED_OK".into(),
                session_id: Some("pri-sid-1".into()),
                served_model: Some("primary-m".into()),
                usage: None,
                outcome: cook::engine::TurnOutcome::Completed,
                applied_steers: None,
            })
        }
    }));
    let fallback: Arc<dyn Engine> = Arc::new(MockEngine::from_fn(|_req| {
        Ok(TurnResult {
            response: "FB_RESULT_HANDLED_B".into(),
            session_id: Some("fb-ephemeral".into()),
            served_model: Some("fb-m".into()),
            usage: None,
            outcome: cook::engine::TurnOutcome::Completed,
            applied_steers: None,
        })
    }));

    let mk_msg = |id: &str, text: &str, ts: u64| Event {
        id: id.into(),
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: text.into(),
        ts_ms: ts,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            cook::kernel::run_kernel_with_fallback(layout, primary, Some(fallback), stop)
        })
    };
    wait_ready(&layout);
    let inbox = InboxSpool::new(layout.inbox_dir());
    inbox
        .push(&mk_msg("ev-fb-1", "INTENT_A_FB", 1_000))
        .expect("push 1");
    let outbox_dir = layout.outbox_dir("cli");
    let dl1 = Instant::now() + Duration::from_secs(4);
    while Instant::now() < dl1 {
        let count = fs::read_dir(&outbox_dir).map(|d| d.count()).unwrap_or(0);
        if count >= 1 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    inbox
        .push(&mk_msg("ev-pri-2", "INTENT_C_PRI", 2_000))
        .expect("push 2");
    let dl2 = Instant::now() + Duration::from_secs(4);
    while Instant::now() < dl2 {
        let count = fs::read_dir(&outbox_dir).map(|d| d.count()).unwrap_or(0);
        if count >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = k.join();

    let prompts = pri_prompts.lock().unwrap();
    assert_eq!(
        prompts.len(),
        2,
        "expected 2 primary calls (fail + resumed)"
    );
    assert!(
        prompts[1].contains("FB_RESULT_HANDLED_B") && prompts[1].contains("INTENT_A_FB"),
        "resumed primary turn must include fallback catchup, got: {}",
        prompts[1]
    );
    let final_rec = threads.load(&addr).expect("load").expect("record");
    assert!(
        final_rec.fallback_catchup.is_none(),
        "fallback_catchup must be cleared after successful primary turn"
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn astra_r5_k1_symlink_corrupt_prepared_and_panic_never_replay() {
    use std::os::unix::fs::symlink;

    let mk_sys_msg = |id: &str, text: &str, ts: u64| Event {
        id: id.into(),
        addr: Address::try_new("system:boot").expect("addr"),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: text.into(),
        ts_ms: ts,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    // Subcase 1: Mid-turn symlink to `{broken` at scoped prepared JSON path + blocked sink.
    // Engine runs ONCE (effect=1), prepared disk save fails, `.inflight` MUST survive (never
    // fooled by `is_file()` following the symlink!), and after repair+restart the event holds in
    // `.uncertain/` with ZERO second effect!
    {
        let layout = temp_layout("r5-k1-symlink");
        layout.ensure_dirs().expect("dirs");
        let ev = mk_sys_msg("ev-sym-1", "RUN_ONCE_SYM", 10_000);
        let scope_hex = cook::store::fnv1a_hex(&format!("{}|msg|{}", ev.addr.as_str(), ev.id));
        let prep_json = layout.prepared_dir().join(format!("{scope_hex}.json"));
        let broken_target = layout.root().join("broken_target.json");
        fs::write(&broken_target, "{broken").expect("broken target");

        // Block system:boot sink with a directory.
        let sink_path = layout.threads_dir().join(format!(
            "{}.last_reply.txt",
            cook::store::fnv1a_hex("system:boot")
        ));
        fs::create_dir_all(&sink_path).expect("block sink");

        let effects = Arc::new(AtomicUsize::new(0));
        let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
            let effects = Arc::clone(&effects);
            let prep_json = prep_json.clone();
            let broken_target = broken_target.clone();
            move |_req| {
                let n = effects.fetch_add(1, Ordering::SeqCst) + 1;
                // Place symlink right before save_prepared runs (also blocks disk persistence).
                if !prep_json.exists() && fs::symlink_metadata(&prep_json).is_err() {
                    symlink(&broken_target, &prep_json).expect("symlink");
                }
                Ok(TurnResult {
                    response: format!("OK_{n}"),
                    session_id: Some("s-sym".into()),
                    served_model: Some("mock".into()),
                    ..TurnResult::default()
                })
            }
        }));

        let inbox = InboxSpool::new(layout.inbox_dir());
        inbox.push(&ev).expect("push");

        let stop1 = Arc::new(AtomicBool::new(false));
        let k1 = {
            let layout = layout.clone();
            let eng: Arc<dyn Engine> = Arc::clone(&engine);
            let stop = Arc::clone(&stop1);
            thread::spawn(move || run_kernel(layout, eng, stop))
        };
        wait_ready(&layout);
        let dl1 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl1 && effects.load(Ordering::SeqCst) < 1 {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(120));
        stop1.store(true, Ordering::Relaxed);
        let _ = k1.join();
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(
            fs::symlink_metadata(layout.prepared_dir().join(format!("{scope_hex}.inflight")))
                .is_ok(),
            ".inflight claim must remain on disk when scoped prepared path is a symlink to broken target"
        );

        // Repair both symlink and sink, then restart without re-injecting -> MUST NOT replay!
        let _ = fs::remove_file(&prep_json);
        let _ = fs::remove_dir_all(&sink_path);
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let eng: Arc<dyn Engine> = Arc::clone(&engine);
            let stop = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, eng, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl2 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl2 {
            if unc_dir.is_dir()
                && fs::read_dir(&unc_dir)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            effects.load(Ordering::SeqCst),
            1,
            "symlinked prepared receipt must never replay a second effect after repair+restart"
        );
        assert!(unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() == 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2: Valid pending prepared JSON saved cleanly (`.inflight` cleared), then corrupted on
    // disk to `{broken` before restart -> MUST hold in `.uncertain/`, NEVER replay!
    {
        let layout = temp_layout("r5-k1-corrupt-prepared");
        layout.ensure_dirs().expect("dirs");
        let ev = mk_sys_msg("ev-corrupt-1", "RUN_ONCE_CORRUPT", 11_000);
        let scope_hex = cook::store::fnv1a_hex(&format!("{}|msg|{}", ev.addr.as_str(), ev.id));
        let prep_json = layout.prepared_dir().join(format!("{scope_hex}.json"));
        let sink_path = layout.threads_dir().join(format!(
            "{}.last_reply.txt",
            cook::store::fnv1a_hex("system:boot")
        ));
        fs::create_dir_all(&sink_path).expect("block sink");

        let effects = Arc::new(AtomicUsize::new(0));
        let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
            let effects = Arc::clone(&effects);
            move |_req| {
                let n = effects.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(TurnResult {
                    response: format!("OK_{n}"),
                    session_id: Some("s-cor".into()),
                    served_model: Some("mock".into()),
                    ..TurnResult::default()
                })
            }
        }));
        InboxSpool::new(layout.inbox_dir()).push(&ev).expect("push");
        let stop1 = Arc::new(AtomicBool::new(false));
        let k1 = {
            let layout = layout.clone();
            let eng: Arc<dyn Engine> = Arc::clone(&engine);
            let stop = Arc::clone(&stop1);
            thread::spawn(move || run_kernel(layout, eng, stop))
        };
        wait_ready(&layout);
        let dl1 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl1 && !prep_json.is_file() {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(120));
        stop1.store(true, Ordering::Relaxed);
        let _ = k1.join();
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(prep_json.is_file());

        // Corrupt the valid prepared JSON and unblock sink before restarting.
        fs::write(&prep_json, "{broken").expect("corrupt prepared");
        let _ = fs::remove_dir_all(&sink_path);
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let eng: Arc<dyn Engine> = Arc::clone(&engine);
            let stop = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, eng, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl2 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl2 {
            if unc_dir.is_dir()
                && fs::read_dir(&unc_dir)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            effects.load(Ordering::SeqCst),
            1,
            "corrupted prepared JSON must quarantine as uncertain and never replay"
        );
        assert!(unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() == 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 3: Engine increments effect counter, panics on call 1, and would succeed on call 2 ->
    // single signal MUST produce at most 1 effect and quarantine in `.uncertain/`.
    {
        let layout = temp_layout("r5-k1-panic-once");
        layout.ensure_dirs().expect("dirs");
        let effects = Arc::new(AtomicUsize::new(0));
        let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
            let effects = Arc::clone(&effects);
            move |_req| {
                let n = effects.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    panic!("post-effect unwind");
                }
                Ok(TurnResult {
                    response: "SECOND_SHOULD_NEVER_RUN".into(),
                    ..TurnResult::default()
                })
            }
        }));
        InboxSpool::new(layout.inbox_dir())
            .push(&Event::signal(
                "sig-panic-1",
                Address::try_new("system:boot").expect("addr"),
                "boot",
                "trigger once",
                12_000,
            ))
            .expect("push signal");
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl {
            if unc_dir.is_dir()
                && fs::read_dir(&unc_dir)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(150));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(
            effects.load(Ordering::SeqCst),
            1,
            "caught unwind must NEVER re-execute a second time in the same kernel"
        );
        assert!(unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() == 1);
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn astra_r5_k2_live_steer_midturn_error_crash_and_positive_rollback() {
    use cook::engine::{InterruptMask, TurnInterrupt};

    struct SteerTestEngine {
        mode: &'static str,
        effects: Arc<AtomicUsize>,
        steer_seen: Arc<AtomicBool>,
        steer_gate: Arc<AtomicBool>,
        prompts_seen: Arc<Mutex<Vec<String>>>,
    }

    impl Engine for SteerTestEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.prompts_seen
                .lock()
                .unwrap()
                .push(req.prompt.to_string());
            if req.prompt.lines().last().unwrap_or("").contains("ROOT_A") {
                // Signal test harness to inject live steer B, then poll until steer arrives.
                self.steer_gate.store(true, Ordering::SeqCst);
                let dl = Instant::now() + Duration::from_secs(3);
                while Instant::now() < dl {
                    if let Some(poll) = req.poll_interrupt {
                        if let Some(TurnInterrupt::Steer(_)) = poll(InterruptMask::CancelOrSteer) {
                            self.steer_seen.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                assert!(
                    self.steer_seen.load(Ordering::SeqCst),
                    "steer B never arrived"
                );
                match self.mode {
                    "applied_401" => {
                        // Steer B was applied to step 2 and executed a side effect, then step 3 got 401.
                        self.effects.fetch_add(1, Ordering::SeqCst);
                        return Err(cook::error::Error::msg("HTTP 401 unauthorized")
                            .with_side_effects()
                            .with_applied_steers(1));
                    }
                    "rollback_401" => {
                        // Steer B arrived right before step 2 failed with 401 (rolled back, applied_steers=0).
                        return Err(
                            cook::error::Error::msg("HTTP 401 unauthorized").with_applied_steers(0)
                        );
                    }
                    _ => unreachable!(),
                }
            }
            // Standalone execution of B (must NOT run in `applied_401`, MUST run in `rollback_401`!).
            self.effects.fetch_add(1, Ordering::SeqCst);
            Ok(TurnResult {
                response: "STANDALONE_B_RAN".into(),
                session_id: Some("s-k2".into()),
                served_model: Some("mock".into()),
                applied_steers: Some(0),
                ..TurnResult::default()
            })
        }
        fn supports_steer(&self) -> bool {
            true
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({"kind": "mock", "engine": "mock-steer"})
        }
    }

    let mk_msg = |addr: &Address, id: &str, text: &str, ts: u64| Event {
        id: id.into(),
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "derek".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: text.into(),
        ts_ms: ts,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    // Subcase 1 (K2 same-process HTTP 401 after steer B applied):
    // B MUST quarantine in `.uncertain/`, total effects MUST stay 1, B must NOT run standalone!
    {
        let layout = temp_layout("r5-k2-applied-401");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("cli:k2-401").expect("addr");
        let effects = Arc::new(AtomicUsize::new(0));
        let steer_seen = Arc::new(AtomicBool::new(false));
        let steer_gate = Arc::new(AtomicBool::new(false));
        let prompts_seen = Arc::new(Mutex::new(Vec::new()));
        let engine: Arc<dyn Engine> = Arc::new(SteerTestEngine {
            mode: "applied_401",
            effects: Arc::clone(&effects),
            steer_seen: Arc::clone(&steer_seen),
            steer_gate: Arc::clone(&steer_gate),
            prompts_seen: Arc::clone(&prompts_seen),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let inbox = InboxSpool::new(layout.inbox_dir());
        inbox
            .push(&mk_msg(&addr, "ev-root-a", "ROOT_A", 1_000))
            .expect("push A");
        let dl = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl && !steer_gate.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        let b_ev = mk_msg(&addr, "ev-steer-b", "STEER_B", 2_000);
        inbox.push(&b_ev).expect("push B");

        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl2 {
            if unc_dir.is_dir()
                && fs::read_dir(&unc_dir)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        assert_eq!(
            effects.load(Ordering::SeqCst),
            1,
            "applied live steer B must NEVER run a second standalone effect after parent 401"
        );
        assert_eq!(prompts_seen.lock().unwrap().len(), 1);
        assert!(unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() == 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2 (K2 positive rollback control: steer B rolled back with applied_steers=0):
    // B's durable claim MUST be cleared on rollback so unseen B runs cleanly standalone next!
    {
        let layout = temp_layout("r5-k2-rollback-401");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("cli:k2-rb").expect("addr");
        let effects = Arc::new(AtomicUsize::new(0));
        let steer_seen = Arc::new(AtomicBool::new(false));
        let steer_gate = Arc::new(AtomicBool::new(false));
        let prompts_seen = Arc::new(Mutex::new(Vec::new()));
        let engine: Arc<dyn Engine> = Arc::new(SteerTestEngine {
            mode: "rollback_401",
            effects: Arc::clone(&effects),
            steer_seen: Arc::clone(&steer_seen),
            steer_gate: Arc::clone(&steer_gate),
            prompts_seen: Arc::clone(&prompts_seen),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let inbox = InboxSpool::new(layout.inbox_dir());
        inbox
            .push(&mk_msg(&addr, "ev-root-rb", "ROOT_A", 1_000))
            .expect("push A");
        let dl = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl && !steer_gate.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        inbox
            .push(&mk_msg(&addr, "ev-steer-rb", "STEER_B", 2_000))
            .expect("push B");

        let replies = wait_outbox(&layout, "cli", 2, Duration::from_secs(5));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        assert_eq!(
            effects.load(Ordering::SeqCst),
            1,
            "positively rolled-back steer B must execute standalone once"
        );
        assert!(
            replies.iter().any(|r| r.text.contains("STANDALONE_B_RAN")),
            "expected standalone reply for rolled-back steer B: {replies:?}"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 3 (K2 durable steer claim on disk carries parent_event_id -> simulated SIGKILL +
    // restart holds BOTH root A and claimed steer B in `.uncertain/` with ZERO replay!).
    {
        let layout = temp_layout("r5-k2-crash-restart");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("cli:k2-crash").expect("addr");
        let ev_a = mk_msg(&addr, "ev-crash-a", "CRASH_A", 1_000);
        let ev_b = mk_msg(&addr, "ev-crash-b", "CRASH_B", 2_000);
        let scope_a = cook::store::fnv1a_hex(&format!("{}|msg|{}", ev_a.addr.as_str(), ev_a.id));
        let scope_b = cook::store::fnv1a_hex(&format!("{}|msg|{}", ev_b.addr.as_str(), ev_b.id));
        let inbox = InboxSpool::new(layout.inbox_dir());
        inbox.push(&ev_a).expect("push A");
        inbox.push(&ev_b).expect("push B");
        // Both root A and live-steered B have durable `.inflight` claims left by SIGKILL.
        fs::write(
            layout.prepared_dir().join(format!("{scope_a}.inflight")),
            r#"{"addr":"cli:k2-crash","event_id":"ev-crash-a","started_ms":1000}"#,
        )
        .expect("claim A");
        fs::write(
            layout.prepared_dir().join(format!("{scope_b}.inflight")),
            r#"{"addr":"cli:k2-crash","event_id":"ev-crash-b","parent_event_id":"ev-crash-a","started_ms":2000}"#,
        )
        .expect("claim B");

        let calls = Arc::new(AtomicUsize::new(0));
        let engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
            let calls = Arc::clone(&calls);
            move |_req| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(TurnResult::default())
            }
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl {
            if unc_dir.is_dir() && fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "neither root A nor claimed steer B may replay after crash+restart"
        );
        assert_eq!(fs::read_dir(&unc_dir).expect("unc").count(), 2);
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn astra_r5_m3_fallback_catchup_overflow_keeps_newest_outcomes() {
    let layout = temp_layout("r5-m3-fb-overflow");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:m3-fb").expect("addr");
    let threads = cook::store::ThreadStore::new(layout.threads_dir());
    threads
        .save(&cook::store::ThreadRecord {
            addr: addr.clone(),
            session_id: Some("pri-sid-m3".into()),
            engine: Some("mock".into()),
            last_model: Some("primary-m".into()),
            updated_ms: 1_000,
            prompt_hash: Some(7),
            usage: None,
            revision: 1,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed primary");

    let pri_calls = Arc::new(AtomicUsize::new(0));
    let pri_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let primary: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let pri_calls = Arc::clone(&pri_calls);
        let pri_prompts = Arc::clone(&pri_prompts);
        move |req| {
            let n = pri_calls.fetch_add(1, Ordering::SeqCst) + 1;
            pri_prompts.lock().unwrap().push(req.prompt.to_string());
            if n <= 8 {
                return Err(cook::error::Error::msg("HTTP 401 unauthorized"));
            }
            Ok(TurnResult {
                response: "PRIMARY_RESTORED".into(),
                session_id: Some("pri-sid-m3".into()),
                served_model: Some("primary-m".into()),
                ..TurnResult::default()
            })
        }
    }));
    let fb_calls = Arc::new(AtomicUsize::new(0));
    let fallback: Arc<dyn Engine> = Arc::new(MockEngine::from_fn({
        let fb_calls = Arc::clone(&fb_calls);
        move |_req| {
            let n = fb_calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(TurnResult {
                response: format!("FB_OUT_{n}_{}", "R".repeat(490)),
                session_id: Some(format!("fb-{n}")),
                served_model: Some("fb-m".into()),
                ..TurnResult::default()
            })
        }
    }));

    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            cook::kernel::run_kernel_with_fallback(layout, primary, Some(fallback), stop)
        })
    };
    wait_ready(&layout);
    let inbox = InboxSpool::new(layout.inbox_dir());
    let outbox_dir = layout.outbox_dir("cli");
    for i in 1..=8u64 {
        inbox
            .push(&Event {
                id: format!("ev-fb-{i}"),
                addr: addr.clone(),
                kind: EventKind::Message,
                sender: "owner".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: format!("FB_IN_{i}_{}", "I".repeat(290)),
                ts_ms: 1_000 * i,
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push fb");
        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl {
            if fs::read_dir(&outbox_dir).map(|d| d.count()).unwrap_or(0) >= i as usize {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
    inbox
        .push(&Event {
            id: "ev-pri-restore".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            text: "RESTORE_CHECK".into(),
            ts_ms: 20_000,
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
        })
        .expect("push restore");
    let dl = Instant::now() + Duration::from_secs(4);
    while Instant::now() < dl {
        if fs::read_dir(&outbox_dir).map(|d| d.count()).unwrap_or(0) >= 9 {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = k.join();

    let prompts = pri_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 9);
    let restored = &prompts[8];
    assert!(
        restored.contains("[earlier fallback outcomes omitted;"),
        "expected omitted-earlier header on overflow: {restored}"
    );
    for tag in ["FB_OUT_8_", "FB_OUT_7_", "FB_OUT_6_"] {
        assert!(
            restored.contains(tag),
            "newest fallback outcome {tag} must be preserved on overflow, got: {restored}"
        );
    }
    assert!(
        !restored.contains("FB_OUT_1_"),
        "oldest fallback outcome should be evicted before newest: {restored}"
    );
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn astra_r6_k1_missing_pending_json_symlink_prepared_parent_and_swapped_inbox_never_replay() {
    use cook::store::fnv1a_hex;
    use std::os::unix::fs::symlink;

    struct CountEngine {
        calls: Arc<AtomicUsize>,
        gate_before_return: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    }

    impl Engine for CountEngine {
        fn run_turn(&self, _req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((entered, release)) = &self.gate_before_return {
                entered.store(true, Ordering::SeqCst);
                let dl = Instant::now() + Duration::from_secs(5);
                while !release.load(Ordering::SeqCst) && Instant::now() < dl {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Ok(TurnResult {
                response: format!("OK_{n}"),
                session_id: Some("s-r6-k1".into()),
                served_model: Some("mock".into()),
                ..TurnResult::default()
            })
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({"kind": "mock", "engine": "mock-r6-k1"})
        }
    }

    let mk_sys_msg = |id: &str| Event {
        id: id.into(),
        addr: Address::try_new("system:boot").expect("addr"),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: "DO_EFFECT".into(),
        ts_ms: 1_000,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    // Subcase 1 (R6-01A): Blocked sink creates pending JSON + retains `.inflight`; after stop,
    // removing ONLY the pending JSON and unblocking sink MUST quarantine (never replay a 2nd time!).
    {
        let layout = temp_layout("r6-k1-missing-pending");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("system:boot").expect("addr");
        let sink_path = layout
            .threads_dir()
            .join(format!("{}.last_reply.txt", fnv1a_hex(addr.as_str())));
        fs::create_dir_all(&sink_path).expect("block sink with dir");

        let calls = Arc::new(AtomicUsize::new(0));
        let stop1 = Arc::new(AtomicBool::new(false));
        let k1 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountEngine {
                calls: Arc::clone(&calls),
                gate_before_return: None,
            });
            let stop = Arc::clone(&stop1);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let ev = mk_sys_msg("ev-r6-missing");
        let scoped = fnv1a_hex(&format!("{}|msg|{}", ev.addr, ev.id));
        let pending_json = layout.prepared_dir().join(format!("{scoped}.json"));
        let inflight_file = layout.prepared_dir().join(format!("{scoped}.inflight"));
        InboxSpool::new(layout.inbox_dir()).push(&ev).expect("push");

        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl && !pending_json.is_file() {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(pending_json.is_file(), "expected pending JSON");
        assert!(
            inflight_file.is_file(),
            ".inflight claim MUST remain alive while inbox event is pending delivery retry"
        );
        stop1.store(true, Ordering::Relaxed);
        let _ = k1.join();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Move ONLY the pending JSON aside, unblock sink, restart!
        fs::remove_file(&pending_json).expect("remove pending json");
        fs::remove_dir_all(&sink_path).expect("unblock sink");
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountEngine {
                calls: Arc::clone(&calls),
                gate_before_return: None,
            });
            let stop = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl2 {
            if unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() >= 1 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "missing pending JSON after stop must quarantine, NEVER execute a second time"
        );
        assert!(unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() == 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2 (R6-01B): Symlinked `state/prepared` parent dir must defer (zero execution,
    // zero writes into redirected target); replacing symlink with real dir executes exactly ONCE.
    {
        let layout = temp_layout("r6-k1-symlink-parent");
        layout.ensure_dirs().expect("dirs");
        let target_dir = layout.root().join("redirected_prepared");
        fs::create_dir_all(&target_dir).expect("create target");

        let calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountEngine {
                calls: Arc::clone(&calls),
                gate_before_return: None,
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        fs::remove_dir_all(layout.prepared_dir()).expect("remove prepared dir");
        symlink(&target_dir, layout.prepared_dir()).expect("symlink prepared dir");

        InboxSpool::new(layout.inbox_dir())
            .push(&mk_sys_msg("ev-r6-symlink"))
            .expect("push");
        thread::sleep(Duration::from_millis(450));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "symlinked state/prepared must defer without execution"
        );
        assert_eq!(
            fs::read_dir(&target_dir).unwrap().count(),
            0,
            "must never write receipts or claims into redirected symlink target"
        );

        // Replace symlink with real directory -> executes cleanly once!
        fs::remove_file(layout.prepared_dir()).expect("unlink prepared symlink");
        fs::create_dir_all(layout.prepared_dir()).expect("recreate real prepared dir");
        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl && calls.load(Ordering::SeqCst) == 0 {
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 3 (R6-01C): Compound fault — block receipt write + park & replace inbox dir with
    // empty dir mid-turn -> `.inflight` MUST stay intact so restoring original inbox quarantines!
    {
        let layout = temp_layout("r6-k1-swapped-inbox");
        layout.ensure_dirs().expect("dirs");
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let stop1 = Arc::new(AtomicBool::new(false));
        let k1 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountEngine {
                calls: Arc::clone(&calls),
                gate_before_return: Some((Arc::clone(&entered), Arc::clone(&release))),
            });
            let stop = Arc::clone(&stop1);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let ev = mk_sys_msg("ev-r6-compound");
        let scoped = fnv1a_hex(&format!("{}|msg|{}", ev.addr, ev.id));
        let receipt_block = layout.prepared_dir().join(format!("{scoped}.json"));
        let inflight_file = layout.prepared_dir().join(format!("{scoped}.inflight"));
        InboxSpool::new(layout.inbox_dir()).push(&ev).expect("push");

        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl && !entered.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(entered.load(Ordering::SeqCst));
        // Block scoped receipt writes AND park original inbox dir behind an empty replacement dir!
        fs::create_dir_all(&receipt_block).expect("block receipt path with dir");
        let parked_inbox = layout.root().join("state").join("inbox_parked");
        fs::rename(layout.inbox_dir(), &parked_inbox).expect("park inbox");
        fs::create_dir_all(layout.inbox_dir()).expect("create empty inbox replacement");
        release.store(true, Ordering::SeqCst);

        let sink_path = layout
            .threads_dir()
            .join(format!("{}.last_reply.txt", fnv1a_hex("system:boot")));
        let dl2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl2 && !sink_path.is_file() {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(150));
        stop1.store(true, Ordering::Relaxed);
        let _ = k1.join();
        assert!(
            inflight_file.is_file(),
            "replaced inbox dir + failed receipt write MUST retain .inflight claim"
        );

        // Repair storage and restore parked inbox -> restart MUST quarantine without 2nd execution!
        fs::remove_dir_all(&receipt_block).expect("clear receipt dir blocker");
        fs::remove_dir_all(layout.inbox_dir()).expect("remove empty replacement inbox");
        fs::rename(&parked_inbox, layout.inbox_dir()).expect("restore original inbox");

        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountEngine {
                calls: Arc::clone(&calls),
                gate_before_return: None,
            });
            let stop = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl3 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl3 {
            if unc_dir.is_dir() && fs::read_dir(&unc_dir).unwrap().count() >= 1 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "compound fault recovery must quarantine, NEVER execute a second time"
        );
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn astra_r6_m3_single_fallback_with_fourteen_steers_preserves_outcome_pointer_and_cap() {
    use cook::engine::{InterruptMask, TurnInterrupt};
    use cook::store::{ThreadRecord, ThreadStore};

    struct PrimaryEngine {
        fail_once: Arc<AtomicBool>,
        seen: Arc<Mutex<Vec<String>>>,
    }
    impl Engine for PrimaryEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.seen.lock().unwrap().push(req.prompt.to_string());
            if self.fail_once.swap(false, Ordering::SeqCst) {
                return Err(cook::error::Error::msg("HTTP 401 primary outage"));
            }
            Ok(TurnResult {
                response: "PRIMARY_RESTORED".into(),
                session_id: Some("sid-r6-m3".into()),
                served_model: Some("primary".into()),
                ..TurnResult::default()
            })
        }
        fn supports_steer(&self) -> bool {
            true
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({"kind": "mock", "engine": "primary-r6-m3"})
        }
    }

    struct SteeredFallbackEngine {
        ready_for_steers: Arc<AtomicBool>,
        steers_pushed: Arc<AtomicBool>,
    }
    impl Engine for SteeredFallbackEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            self.ready_for_steers.store(true, Ordering::SeqCst);
            let dl = Instant::now() + Duration::from_secs(4);
            while !self.steers_pushed.load(Ordering::SeqCst) && Instant::now() < dl {
                thread::sleep(Duration::from_millis(10));
            }
            let mut count = 0usize;
            if let Some(poll) = req.poll_interrupt {
                while let Some(TurnInterrupt::Steer(_)) = poll(InterruptMask::CancelOrSteer) {
                    count += 1;
                }
            }
            assert_eq!(count, 14, "fallback engine must collect all 14 live steers");
            Ok(TurnResult {
                response: "FALLBACK_3_FINAL_ANSWER_MUST_SURVIVE".into(),
                session_id: Some("sid-fb-r6-m3".into()),
                served_model: Some("fallback".into()),
                applied_steers: Some(count),
                ..TurnResult::default()
            })
        }
        fn supports_steer(&self) -> bool {
            true
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({"kind": "mock", "engine": "fallback-r6-m3"})
        }
    }

    let layout = temp_layout("r6-m3-14-steers");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("cli:r6-m3").expect("addr");
    let threads = ThreadStore::new(layout.threads_dir());
    threads
        .save(&ThreadRecord {
            addr: addr.clone(),
            session_id: Some("sid-r6-m3".into()),
            last_model: Some("primary".into()),
            updated_ms: 1,
            usage: Default::default(),
            revision: 1,
            engine: Some("primary-r6-m3".into()),
            prompt_hash: None,
            fallback_catchup: None,
            config: None,
        })
        .expect("seed thread");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let ready = Arc::new(AtomicBool::new(false));
    let pushed = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let primary: Arc<dyn Engine> = Arc::new(PrimaryEngine {
            fail_once: Arc::new(AtomicBool::new(true)),
            seen: Arc::clone(&seen),
        });
        let fallback: Arc<dyn Engine> = Arc::new(SteeredFallbackEngine {
            ready_for_steers: Arc::clone(&ready),
            steers_pushed: Arc::clone(&pushed),
        });
        let stop = Arc::clone(&stop);
        thread::spawn(move || {
            cook::kernel::run_kernel_with_fallback(layout, primary, Some(fallback), stop)
        })
    };
    wait_ready(&layout);
    let inbox = InboxSpool::new(layout.inbox_dir());
    let mk = |id: String, text: String, ts: u64| Event {
        id,
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text,
        ts_ms: ts,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };
    inbox
        .push(&mk("ev-fb-root".into(), "ROOT_WORK".into(), 1_000))
        .expect("push root");
    let dl = Instant::now() + Duration::from_secs(4);
    while Instant::now() < dl && !ready.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(10));
    }
    for i in 1..=14u64 {
        inbox
            .push(&mk(
                format!("ev-steer-{i:02}"),
                format!("STEER_{i:02}_{}", "S".repeat(300)),
                1_000 + i,
            ))
            .expect("push steer");
    }
    thread::sleep(Duration::from_millis(120));
    pushed.store(true, Ordering::SeqCst);

    let outbox_dir = layout.outbox_dir("cli");
    let dl2 = Instant::now() + Duration::from_secs(5);
    while Instant::now() < dl2 && fs::read_dir(&outbox_dir).map(|d| d.count()).unwrap_or(0) < 1 {
        thread::sleep(Duration::from_millis(20));
    }
    let rec = threads
        .load(&addr)
        .expect("load thread")
        .expect("thread record");
    let catchup = rec.fallback_catchup.expect("fallback_catchup");
    assert!(
        catchup.chars().count() <= 4_000,
        "fallback_catchup must stay strictly <= 4,000 chars, got {}",
        catchup.chars().count()
    );
    assert!(
        catchup.contains("FALLBACK_3_FINAL_ANSWER_MUST_SURVIVE"),
        "newest fallback outcome MUST survive even with 14 steers: {catchup}"
    );
    assert!(
        catchup.contains("[earlier fallback outcomes omitted;"),
        "omission pointer MUST be present when steers were trimmed: {catchup}"
    );
    assert!(
        catchup.contains("ev-steer-14"),
        "newest applied steer should be preserved: {catchup}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = k.join();
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn astra_r7_01_02_03_04_07_uncertain_tombstone_safe_quarantine_and_queue_revalidation() {
    use cook::store::{fnv1a_hex, write_json_atomic, PromoteMeta};
    use std::os::unix::fs::symlink;

    struct CountGateEngine {
        calls: Arc<AtomicUsize>,
        prompts: Arc<Mutex<Vec<String>>>,
        started: Option<Arc<AtomicBool>>,
        release: Option<Arc<AtomicBool>>,
        panic_on_first: bool,
    }
    impl Engine for CountGateEngine {
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            self.prompts.lock().unwrap().push(req.prompt.to_string());
            if let Some(ref s) = self.started {
                s.store(true, Ordering::SeqCst);
            }
            if let Some(ref r) = self.release {
                let dl = Instant::now() + Duration::from_secs(5);
                while !r.load(Ordering::SeqCst) && Instant::now() < dl {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            if self.panic_on_first && n == 1 {
                panic!("simulated post-admission crash");
            }
            Ok(TurnResult {
                response: format!("REPLY_{n}"),
                session_id: Some("sid-r7".into()),
                served_model: Some("mock-r7".into()),
                ..TurnResult::default()
            })
        }
        fn info(&self) -> serde_json::Value {
            serde_json::json!({"kind": "mock", "engine": "r7-gate"})
        }
    }

    let make_msg = |id: &str, text: &str, ts_ms: u64| Event {
        id: id.into(),
        addr: Address::system("boot"),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        text: text.into(),
        ts_ms,
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
    };

    // Subcase 1 (R7-01): Two byte-identical inbox files for event A + post-admission crash +
    // delayed redelivery after quarantine -> MUST execute at most ONCE total!
    {
        let layout = temp_layout("r7-01-dup-uncertain");
        layout.ensure_dirs().expect("dirs");
        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let inbox = InboxSpool::new(layout.inbox_dir());
        let ev = make_msg("ev-r7-dup-a", "do once", 1_000);
        inbox.push(&ev).expect("push copy 1");
        inbox.push(&ev).expect("push copy 2");

        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountGateEngine {
                calls: Arc::clone(&calls),
                prompts: Arc::clone(&prompts),
                started: None,
                release: None,
                panic_on_first: true,
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl {
            let cnt = fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0);
            if cnt >= 2 && inbox.count() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "two identical inbox copies after uncertain crash MUST execute only once"
        );
        // Delayed redelivery of the same logical event ID after quarantine MUST also be held!
        inbox.push(&ev).expect("push delayed copy 3");
        let dl2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl2 {
            let cnt = fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0);
            if cnt >= 3 && inbox.count() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "delayed redelivery after uncertain tombstone MUST NOT execute again"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2 (R7-02): Redirected `state/inbox/.uncertain` symlink MUST NOT receive the event
    // and MUST retain `.inflight` ownership until repaired!
    {
        let layout = temp_layout("r7-02-uncertain-link");
        layout.ensure_dirs().expect("dirs");
        let external = temp_layout("r7-02-uncertain-ext");
        let ext_dir = external.root().join("sink");
        fs::create_dir_all(&ext_dir).expect("ext dir");
        symlink(&ext_dir, layout.inbox_dir().join(".uncertain")).expect("symlink .uncertain");

        let ev = make_msg("ev-r7-qlink", "held event", 1_000);
        let scope = fnv1a_hex("system:boot|msg|ev-r7-qlink");
        let inflight = layout.prepared_dir().join(format!("{scope}.inflight"));
        fs::write(&inflight, r#"{"event_id":"ev-r7-qlink"}"#).expect("seed inflight");
        InboxSpool::new(layout.inbox_dir())
            .push(&ev)
            .expect("push ev");

        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountGateEngine {
                calls: Arc::clone(&calls),
                prompts: Arc::clone(&prompts),
                started: None,
                release: None,
                panic_on_first: false,
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        thread::sleep(Duration::from_millis(350));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "event must not execute when .inflight exists"
        );
        assert_eq!(
            fs::read_dir(&ext_dir).unwrap().count(),
            0,
            "quarantine MUST NOT follow symlinked .uncertain directory"
        );
        assert!(
            inflight.is_file(),
            ".inflight claim MUST remain intact when quarantine fails on symlinked .uncertain"
        );
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        let _ = fs::remove_dir_all(layout.root());
        let _ = fs::remove_dir_all(external.root());
    }

    // Subcase 3 (R7-03 + R7-07): Busy address queues stale event behind active turn A;
    // (a) retracted inbox file behind A is discarded silently with 0 model calls (R7-07);
    // (b) replaced/repaired promotion key behind A discards stale WRONG_CONTENT and delivers
    //     ONLY the fresh RIGHT_NOTE_R7 (R7-03)!
    {
        let layout = temp_layout("r7-03-07-revalidate");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::system("boot");
        let inbox = InboxSpool::new(layout.inbox_dir());
        let occ = "prom-r7-busy-occ".to_string();
        let meta = PromoteMeta {
            promoted_ms: cook::store::now_ms(),
            release_path: "/nonexistent/rel".into(),
            notify_addr: addr.clone(),
            pending_verify: true,
            continuation_note: Some("RIGHT_NOTE_R7".into()),
            occurrence_id: Some(occ.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        let ev_a = make_msg("ev-r7-a", "FIRST_TURN_A", 1_000);
        let ev_retract =
            Event::signal("wrk-j-1", addr.clone(), "worker:j", "RETRACTED_WAKE", 1_001);
        let ev_wrong = Event::signal(occ.clone(), addr.clone(), "promote", "WRONG_CONTENT", 1_002);
        inbox.push(&ev_a).expect("push A");
        let retracted_path = inbox.push(&ev_retract).expect("push worker wake");
        let prom_path = inbox
            .push_with_key(&occ, &ev_wrong)
            .expect("push wrong prom key");

        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountGateEngine {
                calls: Arc::clone(&calls),
                prompts: Arc::clone(&prompts),
                started: Some(Arc::clone(&started)),
                release: Some(Arc::clone(&release)),
                panic_on_first: false,
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let dl = Instant::now() + Duration::from_secs(4);
        while !started.load(Ordering::SeqCst) && Instant::now() < dl {
            thread::sleep(Duration::from_millis(10));
        }
        // Let kernel scan both trailing files into the busy address's in-memory queue.
        thread::sleep(Duration::from_millis(120));
        // Retract the worker signal (R7-07) AND replace the promotion key with genuine text (R7-03).
        fs::remove_file(&retracted_path).expect("retract worker signal");
        fs::remove_file(&prom_path).expect("remove conflicting prom key");
        let right_text = meta.expected_continuation_text().expect("expected text");
        let ev_right = Event::signal(occ.clone(), addr.clone(), "promote", right_text, 1_003);
        inbox
            .push_with_key(&occ, &ev_right)
            .expect("write genuine prom key");
        let mut verified_meta = meta.clone();
        verified_meta.pending_verify = false;
        verified_meta.continuation_note = None;
        write_json_atomic(&layout.promote_meta_path(), &verified_meta).expect("retire promote");
        // Release turn A!
        release.store(true, Ordering::SeqCst);

        let dl2 = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl2 && (calls.load(Ordering::SeqCst) < 2 || inbox.count() > 0) {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(150));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        let seen = prompts.lock().unwrap().clone();
        assert_eq!(
            seen.len(),
            2,
            "expected exactly 2 turns (A + genuine promotion, 0 retracted wake): {seen:?}"
        );
        assert!(
            !seen.iter().any(|p| p.contains("RETRACTED_WAKE")),
            "retracted worker signal MUST NOT be delivered from RAM queue: {seen:?}"
        );
        assert!(
            !seen.iter().any(|p| p.contains("WRONG_CONTENT")),
            "stale WRONG_CONTENT MUST NOT outlive live promotion repair: {seen:?}"
        );
        assert!(
            seen.iter().any(|p| p.contains("RIGHT_NOTE_R7")),
            "genuine repaired RIGHT_NOTE_R7 MUST be delivered: {seen:?}"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 4 (R7-04): Receipt lacking `payload_hash` MUST be rejected as corrupt/invalid
    // (quarantined without silently serving stale reply to modified text)!
    {
        let layout = temp_layout("r7-04-nohash");
        layout.ensure_dirs().expect("dirs");
        let ev = make_msg("ev-nohash", "CHANGED_TEXT", 1_000);
        let scope = fnv1a_hex("system:boot|msg|ev-nohash");
        let prep_path = layout.prepared_dir().join(format!("{scope}.json"));
        let forged = serde_json::json!({
            "addr": "system:boot",
            "event_id": "ev-nohash",
            "state": "published",
            "delivery_attempts": 1,
            "next_retry_ms": 0,
            "updated_ms": 1000,
            "outbound": {
                "id": "out-1",
                "addr": "system:boot",
                "text": "OLD_OK_1",
                "ts_ms": 1000,
                "in_reply_to": "ev-nohash"
            }
        });
        write_json_atomic(&prep_path, &forged).expect("write receipt without payload_hash");
        InboxSpool::new(layout.inbox_dir())
            .push(&ev)
            .expect("push changed ev");

        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(CountGateEngine {
                calls: Arc::clone(&calls),
                prompts: Arc::clone(&prompts),
                started: None,
                release: None,
                panic_on_first: false,
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl {
            if fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 1 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(
            fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 1,
            "receipt missing payload_hash MUST quarantine rather than silently retiring changed event"
        );
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn r8_steer_receipt_root_receipt_promotion_binding_and_upgrade_transition() {
    use cook::engine::{TurnInterrupt, TurnOutcome};
    use cook::store::{
        event_payload_hash, event_payload_hash_v1, fnv1a_hex, write_json_atomic, PromoteMeta,
    };

    // Subcase 1 (R8-01): Successfully applied live steer B persists a payload-bound consumed
    // receipt so (a) twin B files during A, (b) delayed redelivery of B after A drains, and
    // (c) delayed redelivery of B after restart NEVER execute B standalone!
    {
        struct SteerObserveEngine {
            root_calls: Arc<AtomicUsize>,
            steer_seen: Arc<AtomicUsize>,
            prompts: Arc<Mutex<Vec<String>>>,
            step1_started: Arc<AtomicBool>,
            release_a: Arc<AtomicBool>,
        }
        impl Engine for SteerObserveEngine {
            fn info(&self) -> Value {
                serde_json::json!({"name": "steer-observe"})
            }
            fn supports_steer(&self) -> bool {
                true
            }
            fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
                let n = self.root_calls.fetch_add(1, Ordering::SeqCst) + 1;
                self.prompts.lock().unwrap().push(req.prompt.to_string());
                let mut applied = 0usize;
                if n == 1 {
                    self.step1_started.store(true, Ordering::SeqCst);
                    let dl = Instant::now() + Duration::from_secs(4);
                    while !self.release_a.load(Ordering::SeqCst) && Instant::now() < dl {
                        if let Some(cb) = req.poll_interrupt {
                            if let Some(TurnInterrupt::Steer(_)) = cb(InterruptMask::CancelOrSteer)
                            {
                                self.steer_seen.fetch_add(1, Ordering::SeqCst);
                                applied += 1;
                            }
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    if let Some(cb) = req.poll_interrupt {
                        while let Some(TurnInterrupt::Steer(_)) = cb(InterruptMask::CancelOrSteer) {
                            self.steer_seen.fetch_add(1, Ordering::SeqCst);
                            applied += 1;
                        }
                    }
                }
                Ok(TurnResult {
                    response: format!("OK_{n}"),
                    session_id: Some("sid-r8-steer".into()),
                    served_model: Some("mock-r8".into()),
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: Some(applied),
                })
            }
        }

        let layout = temp_layout("r8-01-steer");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R8_1").expect("addr");
        let inbox = InboxSpool::new(layout.inbox_dir());
        let ev_a = Event {
            id: "ev-r8-a".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: Some("U_OWNER".into()),
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "ROOT_A".into(),
            ts_ms: 1_000,
        };
        let ev_b = Event {
            id: "ev-r8-b".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: Some("U_OWNER".into()),
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "STEER_B".into(),
            ts_ms: 1_005,
        };
        inbox.push(&ev_a).expect("push A");

        let root_calls = Arc::new(AtomicUsize::new(0));
        let steer_seen = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let step1_started = Arc::new(AtomicBool::new(false));
        let release_a = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SteerObserveEngine {
                root_calls: Arc::clone(&root_calls),
                steer_seen: Arc::clone(&steer_seen),
                prompts: Arc::clone(&prompts),
                step1_started: Arc::clone(&step1_started),
                release_a: Arc::clone(&release_a),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let dl = Instant::now() + Duration::from_secs(4);
        while !step1_started.load(Ordering::SeqCst) && Instant::now() < dl {
            thread::sleep(Duration::from_millis(10));
        }
        // Submit TWO twin copies of B during A.
        inbox.push(&ev_b).expect("push B copy 1");
        inbox.push(&ev_b).expect("push B copy 2");
        let dl_s = Instant::now() + Duration::from_secs(4);
        while steer_seen.load(Ordering::SeqCst) < 1 && Instant::now() < dl_s {
            thread::sleep(Duration::from_millis(10));
        }
        release_a.store(true, Ordering::SeqCst);
        let outs = wait_outbox(&layout, "sim", 1, Duration::from_secs(4));
        assert_eq!(outs[0].text, "OK_1");
        // Wait for twin B2 to retire silently, then redeliver B with a fresh timestamp in-process!
        let dl_drain = Instant::now() + Duration::from_secs(4);
        while inbox.count() > 0 && Instant::now() < dl_drain {
            thread::sleep(Duration::from_millis(15));
        }
        let mut ev_b_later = ev_b.clone();
        ev_b_later.ts_ms = 2_000;
        inbox.push(&ev_b_later).expect("push delayed B");
        let dl_drain2 = Instant::now() + Duration::from_secs(4);
        while inbox.count() > 0 && Instant::now() < dl_drain2 {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(120));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        assert_eq!(
            root_calls.load(Ordering::SeqCst),
            1,
            "B must never run standalone"
        );
        assert_eq!(
            steer_seen.load(Ordering::SeqCst),
            1,
            "B must steer exactly once"
        );

        // Now restart kernel and redeliver B again -> STILL 0 standalone runs!
        let mut ev_b_restart = ev_b.clone();
        ev_b_restart.ts_ms = 3_000;
        inbox.push(&ev_b_restart).expect("push B after restart");
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SteerObserveEngine {
                root_calls: Arc::clone(&root_calls),
                steer_seen: Arc::clone(&steer_seen),
                prompts: Arc::clone(&prompts),
                step1_started: Arc::clone(&step1_started),
                release_a: Arc::clone(&release_a),
            });
            let stop2 = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop2))
        };
        wait_ready(&layout);
        let dl_drain3 = Instant::now() + Duration::from_secs(4);
        while inbox.count() > 0 && Instant::now() < dl_drain3 {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(120));
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            root_calls.load(Ordering::SeqCst),
            1,
            "restarted kernel must not replay already-applied steer B"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2 (R8-02): Root reply delivered to sink while receipt path is obstructed by a
    // directory MUST retain `.inflight` across shutdown so removing the obstruction + restart +
    // redelivery holds A in `.uncertain/` instead of replaying (1 total model call).
    {
        struct GateReplyEngine {
            calls: Arc<AtomicUsize>,
            started: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
        }
        impl Engine for GateReplyEngine {
            fn info(&self) -> Value {
                serde_json::json!({"name": "gate-reply"})
            }
            fn run_turn(&self, _req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                self.started.store(true, Ordering::SeqCst);
                let dl = Instant::now() + Duration::from_secs(4);
                while !self.release.load(Ordering::SeqCst) && Instant::now() < dl {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(TurnResult {
                    response: format!("OK_{n}"),
                    session_id: Some("sid-r8-2".into()),
                    served_model: Some("mock-r8".into()),
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: None,
                })
            }
        }

        let layout = temp_layout("r8-02-receipt-dir");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R8_2").expect("addr");
        let inbox = InboxSpool::new(layout.inbox_dir());
        let ev_a = Event {
            id: "ev-r8-root".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "ROOT_EFFECT".into(),
            ts_ms: 1_000,
        };
        let scope = fnv1a_hex("sim:dm:D_R8_2|msg|ev-r8-root");
        let receipt_path = layout.prepared_dir().join(format!("{scope}.json"));
        let inflight_path = layout.prepared_dir().join(format!("{scope}.inflight"));
        inbox.push(&ev_a).expect("push A");

        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(GateReplyEngine {
                calls: Arc::clone(&calls),
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let dl = Instant::now() + Duration::from_secs(4);
        while !started.load(Ordering::SeqCst) && Instant::now() < dl {
            thread::sleep(Duration::from_millis(10));
        }
        // Obstruct receipt path with a directory mid-turn, then let A deliver OK_1.
        fs::create_dir(&receipt_path).expect("obstruct receipt path with dir");
        release.store(true, Ordering::SeqCst);
        let outs = wait_outbox(&layout, "sim", 1, Duration::from_secs(4));
        assert_eq!(outs[0].text, "OK_1");
        let dl_done = Instant::now() + Duration::from_secs(4);
        while inbox.count() > 0 && Instant::now() < dl_done {
            thread::sleep(Duration::from_millis(15));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert!(
            inflight_path.is_file(),
            ".inflight claim MUST remain on disk when published receipt could not be persisted"
        );

        // Remove empty directory obstruction, restart kernel, and redeliver identical A!
        fs::remove_dir(&receipt_path).expect("remove dir obstruction");
        inbox.push(&ev_a).expect("redeliver A after restart");
        let release2 = Arc::new(AtomicBool::new(true));
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(GateReplyEngine {
                calls: Arc::clone(&calls),
                started: Arc::new(AtomicBool::new(false)),
                release: release2,
            });
            let stop2 = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop2))
        };
        wait_ready(&layout);
        let unc_dir = layout.inbox_dir().join(".uncertain");
        let dl_u = Instant::now() + Duration::from_secs(4);
        while Instant::now() < dl_u {
            if fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 1 {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "redelivered root after receipt write failure + restart MUST NOT replay"
        );
        assert!(fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 1);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 3 (R8-03): Competing alternate-filename `B.json` (`WRONG_CONTENT`) queued behind
    // busy turn A ahead of genuine `key-<occ>.json` (`RIGHT_NOTE_R8`) MUST be quarantined without
    // blocking the genuine continuation once `promote-<hash>.expected.json` is persisted.
    {
        struct BusyGateEngine {
            calls: Arc<AtomicUsize>,
            prompts: Arc<Mutex<Vec<String>>>,
            started: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
        }
        impl Engine for BusyGateEngine {
            fn info(&self) -> Value {
                serde_json::json!({"name": "busy-gate"})
            }
            fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                self.prompts.lock().unwrap().push(req.prompt.to_string());
                if n == 1 {
                    self.started.store(true, Ordering::SeqCst);
                    let dl = Instant::now() + Duration::from_secs(4);
                    while !self.release.load(Ordering::SeqCst) && Instant::now() < dl {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                Ok(TurnResult {
                    response: format!("DONE_{n}"),
                    session_id: Some("sid-r8-3".into()),
                    served_model: Some("mock-r8".into()),
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: None,
                })
            }
        }

        let layout = temp_layout("r8-03-alt-filename");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::system("boot");
        let inbox = InboxSpool::new(layout.inbox_dir());
        let occ = "prom-r8-alt-occ".to_string();
        let meta = PromoteMeta {
            promoted_ms: now_ms(),
            release_path: "/nonexistent/rel".into(),
            notify_addr: addr.clone(),
            pending_verify: true,
            continuation_note: Some("RIGHT_NOTE_R8".into()),
            occurrence_id: Some(occ.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        let ev_a = Event::signal("ev-r8-a", addr.clone(), "owner", "FIRST_TURN_A", 100);
        let ev_wrong = Event::signal(occ.clone(), addr.clone(), "promote", "WRONG_CONTENT", 123);
        inbox.push(&ev_a).expect("push A");
        // Write conflicting copy at an alternate filename (distinct from `key-<occ>.json`)!
        inbox
            .push(&ev_wrong)
            .expect("push conflicting alt filename");

        let calls = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(BusyGateEngine {
                calls: Arc::clone(&calls),
                prompts: Arc::clone(&prompts),
                started: Arc::clone(&started),
                release: Arc::clone(&release),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let dl = Instant::now() + Duration::from_secs(4);
        while !started.load(Ordering::SeqCst) && Instant::now() < dl {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(120));

        // Boot writes genuine key, persists promote binding, and clears pending_verify while
        // the competing alternate filename stays untouched ahead in the queue.
        let right_text = meta.expected_continuation_text().expect("expected text");
        let ev_right = Event::signal(occ.clone(), addr.clone(), "promote", right_text, 200);
        inbox
            .push_with_key(&occ, &ev_right)
            .expect("write genuine key");
        write_json_atomic(
            &layout.promote_binding_path(&occ),
            &serde_json::json!({
                "occurrence_id": occ,
                "addr": addr.as_str(),
                "payload_hash": event_payload_hash(&ev_right),
                "ts_ms": now_ms(),
            }),
        )
        .expect("write promotion binding");
        let mut verified = meta.clone();
        verified.pending_verify = false;
        verified.continuation_note = None;
        write_json_atomic(&layout.promote_meta_path(), &verified).expect("retire promote");
        release.store(true, Ordering::SeqCst);

        let dl2 = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl2 && (calls.load(Ordering::SeqCst) < 2 || inbox.count() > 0) {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(150));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        let seen = prompts.lock().unwrap().clone();
        assert_eq!(
            seen.len(),
            2,
            "expected A + genuine continuation only: {seen:?}"
        );
        assert!(
            !seen.iter().any(|p| p.contains("WRONG_CONTENT")),
            "WRONG_CONTENT leaked: {seen:?}"
        );
        assert!(
            seen.iter().any(|p| p.contains("RIGHT_NOTE_R8")),
            "RIGHT_NOTE_R8 missing: {seen:?}"
        );
        let unc_dir = layout.inbox_dir().join(".uncertain");
        assert!(
            fs::read_dir(&unc_dir).map(|d| d.count()).unwrap_or(0) >= 1,
            "conflicting alternate filename must be quarantined in .uncertain/"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 4 (R8-08): Intact Round 7 legacy 6-field `event_payload_hash_v1` pending receipt
    // delivers cleanly across upgrade with 0 model calls and upgrades to canonical v2 hash,
    // while tampered text against a v1 hash still quarantines!
    {
        let layout = temp_layout("r8-08-v1-upgrade");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R8_8").expect("addr");
        let ev = Event {
            id: "ev-r8-legacy".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: Some("U_1".into()),
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "INTACT_PRE_UPGRADE".into(),
            ts_ms: 1_000,
        };
        let scope = fnv1a_hex("sim:dm:D_R8_8|msg|ev-r8-legacy");
        let prep_path = layout.prepared_dir().join(format!("{scope}.json"));
        let v1_hash = event_payload_hash_v1(&ev);
        let v2_hash = event_payload_hash(&ev);
        assert_ne!(v1_hash, v2_hash);
        let pending_r7 = serde_json::json!({
            "addr": "sim:dm:D_R8_8",
            "event_id": "ev-r8-legacy",
            "payload_hash": v1_hash,
            "state": "pending",
            "delivery_attempts": 1,
            "next_retry_ms": 0,
            "updated_ms": 1000,
            "outbound": {
                "id": "out-r7-1",
                "addr": "sim:dm:D_R8_8",
                "text": "OK_FROM_R7",
                "ts_ms": 1000,
                "in_reply_to": "ev-r8-legacy"
            }
        });
        write_json_atomic(&prep_path, &pending_r7).expect("write v1 pending receipt");
        InboxSpool::new(layout.inbox_dir())
            .push(&ev)
            .expect("push intact event");

        struct FailIfCalledEngine(Arc<AtomicUsize>);
        impl Engine for FailIfCalledEngine {
            fn info(&self) -> Value {
                serde_json::json!({"name": "no-call"})
            }
            fn run_turn(&self, _req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(TurnResult {
                    response: "UNEXPECTED".into(),
                    session_id: None,
                    served_model: None,
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: None,
                })
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(FailIfCalledEngine(Arc::clone(&calls)));
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        let outs = wait_outbox(&layout, "sim", 1, Duration::from_secs(4));
        assert_eq!(outs[0].text, "OK_FROM_R7");
        let dl = Instant::now() + Duration::from_secs(4);
        while InboxSpool::new(layout.inbox_dir()).count() > 0 && Instant::now() < dl {
            thread::sleep(Duration::from_millis(15));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "intact v1 pending receipt must not re-run model"
        );
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(&prep_path).expect("read")).expect("json");
        assert_eq!(saved["state"], "published");
        assert_eq!(
            saved["payload_hash"], v2_hash,
            "published receipt must upgrade to v2 payload_hash"
        );
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn r9_consumed_ledger_survives_256_receipt_eviction_and_restart() {
    use cook::engine::{TurnInterrupt, TurnOutcome};

    // R9-01: Complete root A + applied live steer B, then flood 260 unrelated signals across 4
    // other addresses so the bounded 256-file full-reply cache evicts A's and B's `.json` files.
    // Restart kernel and redeliver BOTH A and B (fresh timestamps) -> 0 duplicate executions!
    struct FloodSteerEngine {
        target_calls: Arc<AtomicUsize>,
        steer_seen: Arc<AtomicUsize>,
        other_calls: Arc<AtomicUsize>,
        a_started: Arc<AtomicBool>,
        release_a: Arc<AtomicBool>,
    }
    impl Engine for FloodSteerEngine {
        fn info(&self) -> Value {
            serde_json::json!({"name": "flood-steer"})
        }
        fn supports_steer(&self) -> bool {
            true
        }
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            if req.prompt.contains("FLOOD_SIG_") {
                self.other_calls.fetch_add(1, Ordering::SeqCst);
                return Ok(TurnResult {
                    response: "OK_FLOOD".into(),
                    session_id: None,
                    served_model: Some("mock-r9".into()),
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: None,
                });
            }
            let n = self.target_calls.fetch_add(1, Ordering::SeqCst) + 1;
            let mut applied = 0usize;
            if n == 1 {
                self.a_started.store(true, Ordering::SeqCst);
                let dl = Instant::now() + Duration::from_secs(4);
                while !self.release_a.load(Ordering::SeqCst) && Instant::now() < dl {
                    if let Some(cb) = req.poll_interrupt {
                        if let Some(TurnInterrupt::Steer(_)) = cb(InterruptMask::CancelOrSteer) {
                            self.steer_seen.fetch_add(1, Ordering::SeqCst);
                            applied += 1;
                        }
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                if let Some(cb) = req.poll_interrupt {
                    while let Some(TurnInterrupt::Steer(_)) = cb(InterruptMask::CancelOrSteer) {
                        self.steer_seen.fetch_add(1, Ordering::SeqCst);
                        applied += 1;
                    }
                }
            }
            Ok(TurnResult {
                response: format!("OK_TARGET_{n}"),
                session_id: Some("sid-r9-1".into()),
                served_model: Some("mock-r9".into()),
                usage: None,
                outcome: TurnOutcome::Completed,
                applied_steers: Some(applied),
            })
        }
    }

    let layout = temp_layout("r9-01-retention");
    layout.ensure_dirs().expect("dirs");
    let addr = Address::try_new("sim:dm:D_R9").expect("addr");
    let inbox = InboxSpool::new(layout.inbox_dir());
    let ev_a = Event {
        id: "ev-r9-a".into(),
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: Some("U_1".into()),
        trust: Some(TrustTier::Owner),
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
        text: "TARGET_ROOT_A".into(),
        ts_ms: 1_000,
    };
    let ev_b = Event {
        id: "ev-r9-b".into(),
        addr: addr.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: Some("U_1".into()),
        trust: Some(TrustTier::Owner),
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
        text: "TARGET_STEER_B".into(),
        ts_ms: 1_005,
    };
    inbox.push(&ev_a).expect("push A");

    let target_calls = Arc::new(AtomicUsize::new(0));
    let steer_seen = Arc::new(AtomicUsize::new(0));
    let other_calls = Arc::new(AtomicUsize::new(0));
    let a_started = Arc::new(AtomicBool::new(false));
    let release_a = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let k = {
        let layout = layout.clone();
        let engine: Arc<dyn Engine> = Arc::new(FloodSteerEngine {
            target_calls: Arc::clone(&target_calls),
            steer_seen: Arc::clone(&steer_seen),
            other_calls: Arc::clone(&other_calls),
            a_started: Arc::clone(&a_started),
            release_a: Arc::clone(&release_a),
        });
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout);
    let dl = Instant::now() + Duration::from_secs(4);
    while !a_started.load(Ordering::SeqCst) && Instant::now() < dl {
        thread::sleep(Duration::from_millis(10));
    }
    inbox.push(&ev_b).expect("push B");
    let dl_s = Instant::now() + Duration::from_secs(4);
    while steer_seen.load(Ordering::SeqCst) < 1 && Instant::now() < dl_s {
        thread::sleep(Duration::from_millis(10));
    }
    release_a.store(true, Ordering::SeqCst);
    let outs = wait_outbox(&layout, "sim", 1, Duration::from_secs(4));
    assert_eq!(outs[0].text, "OK_TARGET_1");

    // Push 260 unrelated signals across 4 other addresses to evict A and B from the 256-file reply cache!
    let flood_n = 260usize;
    for i in 0..flood_n {
        let faddr = Address::try_new(format!("sim:dm:FLOOD_{}", i % 4)).expect("faddr");
        let fev = Event::signal(
            format!("sig-flood-{i}"),
            faddr,
            "flood",
            format!("FLOOD_SIG_{i}"),
            2_000 + i as u64,
        );
        inbox.push(&fev).expect("push flood");
    }
    let dl_f = Instant::now() + Duration::from_secs(15);
    while Instant::now() < dl_f
        && (other_calls.load(Ordering::SeqCst) < flood_n || inbox.count() > 0)
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(other_calls.load(Ordering::SeqCst), flood_n);
    stop.store(true, Ordering::Relaxed);
    let _ = k.join();

    assert!(
        layout.consumed_ledger_path().is_file(),
        "durable consumed.jsonl ledger must exist after publications"
    );

    // Restart kernel and redeliver BOTH A and B with fresh timestamps -> ZERO extra executions!
    let mut ev_a2 = ev_a.clone();
    ev_a2.ts_ms = 9_000;
    let mut ev_b2 = ev_b.clone();
    ev_b2.ts_ms = 9_001;
    inbox.push(&ev_a2).expect("redeliver A");
    inbox.push(&ev_b2).expect("redeliver B");

    let stop2 = Arc::new(AtomicBool::new(false));
    let k2 = {
        let layout = layout.clone();
        let engine: Arc<dyn Engine> = Arc::new(FloodSteerEngine {
            target_calls: Arc::clone(&target_calls),
            steer_seen: Arc::clone(&steer_seen),
            other_calls: Arc::clone(&other_calls),
            a_started: Arc::new(AtomicBool::new(false)),
            release_a: Arc::new(AtomicBool::new(true)),
        });
        let stop2 = Arc::clone(&stop2);
        thread::spawn(move || run_kernel(layout, engine, stop2))
    };
    wait_ready(&layout);
    let dl_r = Instant::now() + Duration::from_secs(5);
    while inbox.count() > 0 && Instant::now() < dl_r {
        thread::sleep(Duration::from_millis(15));
    }
    thread::sleep(Duration::from_millis(120));
    stop2.store(true, Ordering::Relaxed);
    let _ = k2.join();

    assert_eq!(
        target_calls.load(Ordering::SeqCst),
        1,
        "eviction of 256-file reply cache MUST NOT permit replay of A or B after restart"
    );
    assert_eq!(steer_seen.load(Ordering::SeqCst), 1);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn r10_upgrade_migration_startup_ledger_recovery_and_unexpired_capacity() {
    use cook::engine::TurnOutcome;
    use cook::store::{event_payload_hash, fnv1a_hex, write_json_atomic};

    struct SimpleCountEngine {
        target_calls: Arc<AtomicUsize>,
        other_calls: Arc<AtomicUsize>,
    }
    impl Engine for SimpleCountEngine {
        fn info(&self) -> Value {
            serde_json::json!({"name": "r10-count"})
        }
        fn run_turn(&self, req: &TurnRequest<'_>) -> cook::error::Result<TurnResult> {
            if req.prompt.contains("FILLER_") {
                self.other_calls.fetch_add(1, Ordering::SeqCst);
                return Ok(TurnResult {
                    response: "OK_FILLER".into(),
                    session_id: None,
                    served_model: Some("mock-r10".into()),
                    usage: None,
                    outcome: TurnOutcome::Completed,
                    applied_steers: None,
                });
            }
            let n = self.target_calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(TurnResult {
                response: format!("OK_TARGET_{n}"),
                session_id: Some("sid-r10".into()),
                served_model: Some("mock-r10".into()),
                usage: None,
                outcome: TurnOutcome::Completed,
                applied_steers: None,
            })
        }
    }

    // Subcase 1 (R10-01): Pre-upgrade published receipt `<scope>.json` (with NO `consumed.jsonl`)
    // MUST migrate into `consumed.jsonl` before 260 unrelated publications prune it, preventing
    // replay after restart!
    {
        let layout = temp_layout("r10-01-upgrade-migrate");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R10_1").expect("addr");
        let ev_a = Event {
            id: "ev-r10-pre".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: Some("U_1".into()),
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "PRE_UPGRADE_A".into(),
            ts_ms: now_ms(),
        };
        let scope = fnv1a_hex("sim:dm:D_R10_1|msg|ev-r10-pre");
        let prep_path = layout.prepared_dir().join(format!("{scope}.json"));
        let ts = now_ms();
        write_json_atomic(
            &prep_path,
            &serde_json::json!({
                "addr": "sim:dm:D_R10_1",
                "event_id": "ev-r10-pre",
                "payload_hash": event_payload_hash(&ev_a),
                "state": "published",
                "delivery_attempts": 1,
                "next_retry_ms": 0,
                "updated_ms": ts,
                "outbound": {
                    "id": "out-pre-1",
                    "addr": "sim:dm:D_R10_1",
                    "text": "OK_PRE",
                    "ts_ms": ts,
                    "in_reply_to": "ev-r10-pre",
                    "disposition": "reply"
                }
            }),
        )
        .expect("seed pre-upgrade published receipt");
        assert!(!layout.consumed_ledger_path().exists());

        let inbox = InboxSpool::new(layout.inbox_dir());
        let target_calls = Arc::new(AtomicUsize::new(0));
        let other_calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        for i in 0..260usize {
            let faddr = Address::try_new(format!("sim:dm:F10_{}", i % 4)).expect("faddr");
            inbox
                .push(&Event::signal(
                    format!("f10-{i}"),
                    faddr,
                    "flood",
                    format!("FILLER_{i}"),
                    ts + 1 + i as u64,
                ))
                .expect("push filler");
        }
        let dl = Instant::now() + Duration::from_secs(15);
        while Instant::now() < dl && (other_calls.load(Ordering::SeqCst) < 260 || inbox.count() > 0)
        {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(other_calls.load(Ordering::SeqCst), 260);
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        // Pre-upgrade receipt file pruned, yet scope is durably in consumed.jsonl!
        assert!(!prep_path.exists(), "old reply cache file should be pruned");
        let ledger = fs::read_to_string(layout.consumed_ledger_path()).expect("read ledger");
        assert!(
            ledger.contains("ev-r10-pre"),
            "pre-upgrade receipt must be migrated to ledger"
        );

        // Restart and redeliver ev_a with fresh timestamp -> 0 executions!
        let mut ev_a2 = ev_a.clone();
        ev_a2.ts_ms = ts + 5_000;
        inbox.push(&ev_a2).expect("redeliver A");
        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop2 = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop2))
        };
        wait_ready(&layout);
        let dl2 = Instant::now() + Duration::from_secs(5);
        while inbox.count() > 0 && Instant::now() < dl2 {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(100));
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();
        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "migrated pre-upgrade receipt must suppress replay after restart"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 2 (R10-02): If `consumed.jsonl` is obstructed by an empty directory during startup
    // and restored intact AFTER `run/ready`, reloading on demand MUST suppress replay!
    {
        let layout = temp_layout("r10-02-startup-recover");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R10_2").expect("addr");
        let ts = now_ms();
        let ev_a = Event {
            id: "ev-r10-rec".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "RECOVER_A".into(),
            ts_ms: ts,
        };
        let scope = fnv1a_hex("sim:dm:D_R10_2|msg|ev-r10-rec");
        let saved_ledger = layout.prepared_dir().join("consumed.saved");
        let ledger_path = layout.consumed_ledger_path();
        fs::write(
            &saved_ledger,
            format!(
                "{}\n",
                serde_json::json!({
                    "scope": scope,
                    "addr": "sim:dm:D_R10_2",
                    "event_id": "ev-r10-rec",
                    "payload_hash": event_payload_hash(&ev_a),
                    "ts_ms": ts,
                })
            ),
        )
        .expect("write saved ledger");
        // Obstruct consumed.jsonl with an empty directory before startup!
        fs::create_dir(&ledger_path).expect("obstruct ledger");

        let target_calls = Arc::new(AtomicUsize::new(0));
        let other_calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        // Restore intact ledger AFTER `run/ready`, then redeliver ev_a!
        fs::remove_dir(&ledger_path).expect("remove ledger dir");
        fs::rename(&saved_ledger, &ledger_path).expect("restore ledger");
        let inbox = InboxSpool::new(layout.inbox_dir());
        let mut ev_a2 = ev_a.clone();
        ev_a2.ts_ms = ts + 1_000;
        inbox.push(&ev_a2).expect("redeliver A after repair");
        let dl = Instant::now() + Duration::from_secs(5);
        while inbox.count() > 0 && Instant::now() < dl {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(120));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "restored ledger after startup read failure MUST reload and suppress replay"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 3 (R10-03): Seeding >65,536 unexpired records in `consumed.jsonl` plus new
    // publications MUST NOT evict unexpired entries by count!
    {
        let layout = temp_layout("r10-03-capacity");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R10_3").expect("addr");
        let ts = now_ms();
        let ev_a = Event {
            id: "ev-r10-cap".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "CAPACITY_A".into(),
            ts_ms: ts,
        };
        let scope = fnv1a_hex("sim:dm:D_R10_3|msg|ev-r10-cap");
        let mut buf = String::with_capacity(66_000 * 110);
        buf.push_str(&format!(
            "{{\"scope\":\"{scope}\",\"addr\":\"sim:dm:D_R10_3\",\"event_id\":\"ev-r10-cap\",\"payload_hash\":\"{}\",\"ts_ms\":{ts}}}\n",
            event_payload_hash(&ev_a)
        ));
        for i in 0..65_540usize {
            let s = format!("{i:016x}");
            buf.push_str(&format!(
                "{{\"scope\":\"{s}\",\"addr\":\"sim:dm:SEED\",\"event_id\":\"s-{i}\",\"payload_hash\":\"0000000000000000\",\"ts_ms\":{}}}\n",
                ts + 1
            ));
        }
        fs::write(layout.consumed_ledger_path(), buf).expect("seed >65536 unexpired ledger");

        let inbox = InboxSpool::new(layout.inbox_dir());
        let target_calls = Arc::new(AtomicUsize::new(0));
        let other_calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        // Publish 5 new signals past 65,536, then redeliver ev_a -> STILL 0 executions!
        for i in 0..5usize {
            inbox
                .push(&Event::signal(
                    format!("cap-new-{i}"),
                    Address::try_new("sim:dm:CAPNEW").expect("addr"),
                    "flood",
                    format!("FILLER_{i}"),
                    ts + 10 + i as u64,
                ))
                .expect("push new");
        }
        let dl = Instant::now() + Duration::from_secs(10);
        while Instant::now() < dl && (other_calls.load(Ordering::SeqCst) < 5 || inbox.count() > 0) {
            thread::sleep(Duration::from_millis(20));
        }
        let mut ev_a2 = ev_a.clone();
        ev_a2.ts_ms = ts + 500;
        inbox.push(&ev_a2).expect("redeliver A past 65536");
        let dl2 = Instant::now() + Duration::from_secs(5);
        while inbox.count() > 0 && Instant::now() < dl2 {
            thread::sleep(Duration::from_millis(15));
        }
        thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();
        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "unexpired ledger entries must NEVER be evicted by count past 65,536"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 4 (R11-01): Active traffic arriving during the `rmdir` -> `rename` repair gap after
    // a startup ledger read failure MUST stay deferred while `consumed.jsonl` is absent, NEVER
    // mark an empty map as loaded, and suppress replay once the intact ledger returns!
    {
        let layout = temp_layout("r11-01-repair-gap");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R11_1").expect("addr");
        let ts = now_ms();
        let ev_a = Event {
            id: "ev-r11-gap".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "GAP_RECOVER_A".into(),
            ts_ms: ts,
        };
        let scope = fnv1a_hex("sim:dm:D_R11_1|msg|ev-r11-gap");
        let saved_ledger = layout.prepared_dir().join("consumed.saved");
        let ledger_path = layout.consumed_ledger_path();
        fs::write(
            &saved_ledger,
            format!(
                "{}\n",
                serde_json::json!({
                    "scope": scope,
                    "addr": "sim:dm:D_R11_1",
                    "event_id": "ev-r11-gap",
                    "payload_hash": event_payload_hash(&ev_a),
                    "ts_ms": ts,
                })
            ),
        )
        .expect("write saved ledger");
        // Obstruct consumed.jsonl with an empty directory before startup.
        fs::create_dir(&ledger_path).expect("obstruct ledger");

        let target_calls = Arc::new(AtomicUsize::new(0));
        let other_calls = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);

        // Queue unrelated signal while obstructed, then remove directory and wait 400ms BEFORE
        // renaming the saved ledger back (exact R11-01 gap)!
        let inbox = InboxSpool::new(layout.inbox_dir());
        inbox
            .push(&Event::signal(
                "sig-r11-unrel",
                Address::try_new("system:qa0").expect("addr"),
                "qa",
                "FILLER_UNREL",
                ts + 10,
            ))
            .expect("push unrelated");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            other_calls.load(Ordering::SeqCst),
            0,
            "must defer while dir obstructs"
        );

        fs::remove_dir(&ledger_path).expect("remove dir obstruction");
        thread::sleep(Duration::from_millis(400));
        // Neither unrelated work nor a freshly created ledger may run while awaiting recovery!
        assert_eq!(
            other_calls.load(Ordering::SeqCst),
            0,
            "unrelated work MUST stay deferred during rmdir->rename repair gap"
        );
        assert!(
            !ledger_path.exists(),
            "kernel MUST NOT create a fresh empty ledger while awaiting recovery"
        );

        // Restore intact ledger byte-for-byte, then redeliver ev_a with fresh ts_ms!
        fs::rename(&saved_ledger, &ledger_path).expect("restore intact ledger");
        let mut ev_a2 = ev_a.clone();
        ev_a2.ts_ms = ts + 1_000;
        inbox.push(&ev_a2).expect("redeliver A after gap restore");
        let dl = Instant::now() + Duration::from_secs(6);
        while Instant::now() < dl && (other_calls.load(Ordering::SeqCst) < 1 || inbox.count() > 0) {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(120));
        stop.store(true, Ordering::Relaxed);
        let _ = k.join();

        assert_eq!(
            other_calls.load(Ordering::SeqCst),
            1,
            "unrelated work should complete cleanly once intact ledger is restored"
        );
        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "redelivered A after active repair gap MUST NOT replay"
        );
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase 5 (R12-01): A kernel restart / replacement occurring INSIDE the 500 ms absent-ledger
    // repair gap (with surviving cached `*.json` receipts in `state/prepared/` and `.ledger.initialized`
    // on disk) MUST NOT treat the absent path as a fresh empty ledger, MUST NOT run
    // `migrate_existing_published_receipts()` into a substitute ledger, and MUST keep both queued
    // retries and unrelated traffic deferred until the intact original ledger is restored!
    {
        let layout = temp_layout("r12-01-reload-gap");
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("sim:dm:D_R12_1").expect("addr");
        let ts = now_ms();
        let ev_a = Event {
            id: "ev-r12-gap".into(),
            addr: addr.clone(),
            kind: EventKind::Message,
            sender: "owner".into(),
            sender_id: None,
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            text: "RELOAD_GAP_A".into(),
            ts_ms: ts,
        };
        let scope_a = fnv1a_hex("sim:dm:D_R12_1|msg|ev-r12-gap");
        let scope_f = fnv1a_hex("system:qa0|sig|sig-filler-surviving");
        let filler_ev = Event::signal(
            "sig-filler-surviving",
            Address::try_new("system:qa0").expect("addr"),
            "qa",
            "FILLER_SURVIVING",
            ts + 5,
        );
        // Write a surviving published filler receipt (A was pruned from cache, only in saved ledger).
        let filler_receipt = serde_json::json!({
            "addr": "system:qa0",
            "event_id": "sig-filler-surviving",
            "payload_hash": event_payload_hash(&filler_ev),
            "state": "published",
            "delivery_attempts": 1,
            "next_retry_ms": 0,
            "updated_ms": ts + 5,
            "outbox_file": null,
            "outbound": {
                "id": "out-filler",
                "addr": "system:qa0",
                "text": "ok",
                "ts_ms": ts + 5,
                "reply_to_bot": false,
                "partial": false,
                "disposition": "suppressed"
            }
        });
        fs::write(
            layout.prepared_dir().join(format!("{scope_f}.json")),
            serde_json::to_string(&filler_receipt).expect("json"),
        )
        .expect("write surviving filler receipt");

        let saved_ledger = layout.prepared_dir().join("consumed.saved");
        let ledger_path = layout.consumed_ledger_path();
        fs::write(
            &saved_ledger,
            format!(
                "{}\n{}\n",
                serde_json::json!({
                    "scope": scope_a,
                    "addr": "sim:dm:D_R12_1",
                    "event_id": "ev-r12-gap",
                    "payload_hash": event_payload_hash(&ev_a),
                    "ts_ms": ts,
                }),
                serde_json::json!({
                    "scope": scope_f,
                    "addr": "system:qa0",
                    "event_id": "sig-filler-surviving",
                    "payload_hash": event_payload_hash(&filler_ev),
                    "ts_ms": ts + 5,
                })
            ),
        )
        .expect("write saved ledger");
        // Obstruct consumed.jsonl with an empty directory before kernel 1 starts (even without a
        // pre-existing marker, kernel 1's obstructed startup must persist `.ledger.initialized`).
        fs::create_dir(&ledger_path).expect("obstruct ledger");

        let target_calls = Arc::new(AtomicUsize::new(0));
        let other_calls = Arc::new(AtomicUsize::new(0));
        let stop1 = Arc::new(AtomicBool::new(false));
        let k1 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop1);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        assert!(
            layout.consumed_ledger_marker_path().is_file(),
            "obstructed startup must persist durable .ledger.initialized sentinel"
        );

        let inbox = InboxSpool::new(layout.inbox_dir());
        let mut ev_a_retry = ev_a.clone();
        ev_a_retry.ts_ms = ts + 500;
        inbox.push(&ev_a_retry).expect("push retry A");
        inbox
            .push(&Event::signal(
                "sig-r12-unrel",
                Address::try_new("system:qa1").expect("addr"),
                "qa",
                "FILLER_UNRELATED_DURING_RELOAD",
                ts + 501,
            ))
            .expect("push unrelated");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(target_calls.load(Ordering::SeqCst), 0);
        assert_eq!(other_calls.load(Ordering::SeqCst), 0);

        // Remove directory, then stop kernel 1 and start replacement kernel 2 WHILE ledger is absent!
        fs::remove_dir(&ledger_path).expect("remove dir obstruction");
        stop1.store(true, Ordering::Relaxed);
        let _ = k1.join();

        let stop2 = Arc::new(AtomicBool::new(false));
        let k2 = {
            let layout = layout.clone();
            let engine: Arc<dyn Engine> = Arc::new(SimpleCountEngine {
                target_calls: Arc::clone(&target_calls),
                other_calls: Arc::clone(&other_calls),
            });
            let stop = Arc::clone(&stop2);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        thread::sleep(Duration::from_millis(500));

        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "replacement kernel during absent-ledger gap MUST NOT replay pruned A"
        );
        assert_eq!(
            other_calls.load(Ordering::SeqCst),
            0,
            "replacement kernel during absent-ledger gap MUST defer unrelated traffic"
        );
        assert!(
            !ledger_path.exists(),
            "replacement kernel MUST NOT create a substitute ledger from surviving receipts"
        );

        // Restore intact ledger byte-for-byte -> unrelated finishes once, A stays suppressed!
        fs::rename(&saved_ledger, &ledger_path).expect("restore intact ledger");
        let dl = Instant::now() + Duration::from_secs(6);
        while Instant::now() < dl && (other_calls.load(Ordering::SeqCst) < 1 || inbox.count() > 0) {
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(120));
        stop2.store(true, Ordering::Relaxed);
        let _ = k2.join();

        assert_eq!(
            target_calls.load(Ordering::SeqCst),
            0,
            "A MUST remain suppressed after reload + restore"
        );
        assert_eq!(
            other_calls.load(Ordering::SeqCst),
            1,
            "unrelated signal must execute exactly once after restore"
        );
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn thread_read_failures_preserve_state_and_stop_before_dispatch_or_replay() {
    for (case, seed, expected_calls) in [
        ("corrupt", Some("{"), 0),
        (
            "misrouted",
            Some(r#"{"addr":"cli:other","updated_ms":1}"#),
            0,
        ),
        ("post-effect", None, 1),
    ] {
        let layout = temp_layout(case);
        layout.ensure_dirs().expect("dirs");
        let addr = Address::try_new("cli:thread-guard").expect("addr");
        let path = cook::store::ThreadStore::new(layout.threads_dir()).path_for(&addr);
        if let Some(raw) = seed {
            fs::write(&path, raw).expect("seed");
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let engine = Arc::new(MockEngine::from_fn({
            let calls = Arc::clone(&calls);
            let path = path.clone();
            move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                fs::write(&path, "{").expect("simulate interrupted thread update");
                Ok(TurnResult {
                    response: "work completed".into(),
                    ..TurnResult::default()
                })
            }
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let k = {
            let layout = layout.clone();
            let stop = Arc::clone(&stop);
            thread::spawn(move || run_kernel(layout, engine, stop))
        };
        wait_ready(&layout);
        InboxSpool::new(layout.inbox_dir())
            .push(&Event {
                id: "thread-read-failure".into(),
                addr,
                kind: EventKind::Message,
                sender: "Derek".into(),
                sender_id: None,
                trust: Some(TrustTier::Owner),
                text: "run once".into(),
                ts_ms: now_ms(),
                from_bot: false,
                ambient: false,
                addressed_to_other: false,
            })
            .expect("push");
        let msgs = wait_outbox(&layout, "cli", 1, Duration::from_secs(5));
        stop.store(true, Ordering::Relaxed);
        k.join().expect("join").expect("shutdown");
        assert_eq!(calls.load(Ordering::SeqCst), expected_calls, "{case}");
        assert_eq!(
            fs::read_to_string(path).expect("state"),
            seed.unwrap_or("{")
        );
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].disposition.as_deref(), Some("failed"));
        if seed.is_some() {
            assert!(msgs[0].text.contains("No engine was started"));
        } else {
            assert!(msgs[0].text.contains("work completed"));
            assert!(msgs[0].text.contains("before retrying"));
        }
        let _ = fs::remove_dir_all(layout.root());
    }
}
