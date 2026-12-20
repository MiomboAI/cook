//! Integration tests for per-thread configuration (`cook ctl session config`),
//! dynamic multi-engine/multi-provider dispatch (`EngineRegistry`), conversational
//! self-configuration without mid-turn races, and point-in-time session forking (`--at`).

use cook::api_engine::{ApiConfig, ApiEngine, ApiProtocol};
use cook::ctl::{dispatch_ctl, CtlDispatch};
use cook::engine::{Engine, MockEngine, TurnRequest, TurnResult};
use cook::kernel::run_kernel;
use cook::store::{
    create_private_dirs, next_id, now_ms, Address, Event, EventKind, InboxSpool, Layout, Outbound,
    ThreadConfig, ThreadRecord, ThreadStore, TrustTier,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn temp_layout(tag: &str) -> Layout {
    let dir = std::env::temp_dir().join(format!(
        "cook-thread-cfg-{tag}-{}-{}",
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

fn wait_outbox_finals(
    layout: &Layout,
    plugin: &str,
    count: usize,
    timeout: Duration,
) -> Vec<Outbound> {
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
                        if !msg.partial {
                            msgs.push(msg);
                        }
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

fn run_ctl_json(layout: &Layout, args: &[&str]) -> Value {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    match dispatch_ctl(layout, &owned, None).expect("ctl dispatch should succeed") {
        CtlDispatch::InProcess(text) => serde_json::from_str(&text).expect("valid ctl json"),
        CtlDispatch::Plugin { .. } => panic!("expected in-process ctl command"),
    }
}

fn run_ctl_err(layout: &Layout, args: &[&str]) -> String {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    dispatch_ctl(layout, &owned, None)
        .expect_err("ctl dispatch should fail")
        .to_string()
}

fn push_msg(inbox: &InboxSpool, addr: &Address, id: &str, text: &str) {
    inbox
        .push(&Event {
            id: id.to_string(),
            kind: EventKind::Message,
            addr: addr.clone(),
            sender: "derek".into(),
            text: text.to_string(),
            ts_ms: now_ms(),
            trust: Some(TrustTier::Owner),
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            sender_id: None,
        })
        .expect("push event");
}

fn install_mock_cli_engine(layout: &Layout, name: &str) {
    let dir = layout.root().join("plugins").join("engines").join(name);
    fs::create_dir_all(&dir).expect("engine plugin dir");
    fs::write(
        dir.join("plugin.json"),
        json!({
            "name": name,
            "kind": "engine",
            "default_model": "plugin-default-m",
            "default_effort": "medium"
        })
        .to_string(),
    )
    .expect("plugin.json");
    let run = dir.join("run");
    let script = r#"#!/bin/sh
cat >/dev/null
printf '{"response":"plugin=%s model=%s effort=%s workdir=%s parent=%s","session_id":"cli-sid-1","served_model":"%s"}\n' \
  "mock-cli" "${COOK_MODEL:-}" "${COOK_EFFORT:-}" "${COOK_WORKDIR:-}" "${COOK_PARENT_ADDR:-}" "${COOK_MODEL:-plugin-default-m}"
"#;
    fs::write(&run, script).expect("write run");
    let mut perms = fs::metadata(&run).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&run, perms).expect("chmod");
}

#[test]
fn thread_config_store_roundtrip_validation_and_mid_turn_preservation() {
    let layout = temp_layout("store");
    let store = ThreadStore::new(layout.threads_dir());
    let addr = Address::try_new("cli:store-test").expect("addr");

    // Validation rejects raw secrets and accepts valid POSIX env var names.
    assert!(ThreadConfig::validate_api_key_env("DEEPSEEK_API_KEY").is_ok());
    assert!(ThreadConfig::validate_api_key_env("OPENAI_API_KEY4").is_ok());
    assert!(ThreadConfig::validate_api_key_env("_CUSTOM_KEY").is_ok());
    assert!(ThreadConfig::validate_api_key_env("sk-proj-12345").is_err());
    assert!(ThreadConfig::validate_api_key_env("sk-ant-api03-secret").is_err());
    assert!(ThreadConfig::validate_api_key_env("lowercase_key").is_err());
    assert!(ThreadConfig::validate_api_key_env("9BAD_KEY").is_err());
    assert!(ThreadConfig::validate_api_key_env("BAD KEY").is_err());

    // Initial turn record without config omits `config` key on disk.
    store
        .save(&ThreadRecord {
            addr: addr.clone(),
            session_id: Some("sid-1".into()),
            last_model: Some("gpt-5.4".into()),
            updated_ms: 100,
            usage: None,
            revision: 0,
            engine: Some("openai-responses".into()),
            prompt_hash: Some(42),
            fallback_catchup: None,
            config: None,
        })
        .expect("save initial");
    let raw_on_disk = fs::read_dir(layout.threads_dir())
        .expect("threads dir")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .map(|p| fs::read_to_string(p).expect("read json"))
        .expect("saved thread json");
    assert!(!raw_on_disk.contains("\"config\""));

    // Mid-turn `update_config` mutates config without changing session_id or bumping revision.
    let updated = store
        .update_config(&addr, |cfg| {
            cfg.model = Some("gpt-6.3-astra".into());
            cfg.effort = Some("xhigh".into());
            Ok(())
        })
        .expect("update_config");
    assert_eq!(updated.revision, 0);
    assert_eq!(updated.session_id.as_deref(), Some("sid-1"));
    assert_eq!(
        updated.config.as_ref().and_then(|c| c.model.as_deref()),
        Some("gpt-6.3-astra")
    );

    // Turn finishes with expected_rev=0 and config=None; `save_turn_if_revision` MUST succeed
    // and preserve the mid-turn config update!
    let committed = store
        .save_turn_if_revision(
            &ThreadRecord {
                addr: addr.clone(),
                session_id: Some("sid-2".into()),
                last_model: Some("gpt-5.4".into()),
                updated_ms: 200,
                usage: None,
                revision: 0,
                engine: Some("openai-responses".into()),
                prompt_hash: Some(99),
                fallback_catchup: None,
                config: None,
            },
            0,
        )
        .expect("save_turn_if_revision");
    assert!(committed);
    let after_turn = store.load(&addr).expect("load").expect("present");
    assert_eq!(after_turn.session_id.as_deref(), Some("sid-2"));
    assert_eq!(
        after_turn.config.as_ref().and_then(|c| c.model.as_deref()),
        Some("gpt-6.3-astra")
    );
    assert_eq!(
        after_turn.config.as_ref().and_then(|c| c.effort.as_deref()),
        Some("xhigh")
    );

    // `reset_session` bumps revision (blocking stale turn commits) AND preserves config.
    let prev_sid = store.reset_session(&addr).expect("reset");
    assert_eq!(prev_sid.as_deref(), Some("sid-2"));
    let after_reset = store.load(&addr).expect("load").expect("present");
    assert_eq!(after_reset.revision, 1);
    assert!(after_reset.session_id.is_none());
    assert_eq!(
        after_reset.config.as_ref().and_then(|c| c.model.as_deref()),
        Some("gpt-6.3-astra")
    );

    let stale = store
        .save_turn_if_revision(
            &ThreadRecord {
                addr: addr.clone(),
                session_id: Some("stale-sid".into()),
                last_model: None,
                updated_ms: 300,
                usage: None,
                revision: 0,
                engine: None,
                prompt_hash: None,
                fallback_catchup: None,
                config: None,
            },
            0,
        )
        .expect("stale save check");
    assert!(!stale, "stale turn save must be rejected after reset");

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn ctl_session_config_inspect_set_clear_reset_and_validation() {
    let layout = temp_layout("ctl");
    install_mock_cli_engine(&layout, "mock-cli");
    let alt_dir = layout.root().join("alt-repo");
    fs::create_dir_all(&alt_dir).expect("alt dir");
    fs::write(layout.env_path(), "DEEPSEEK_API_KEY=ds-test-key\n").expect(".env");

    // Help exits cleanly in-process with full flag list.
    match dispatch_ctl(
        &layout,
        &["session".into(), "config".into(), "--help".into()],
        None,
    )
    .expect("help")
    {
        CtlDispatch::InProcess(txt) => {
            assert!(txt.contains("--engine"));
            assert!(txt.contains("--api-key-env"));
            assert!(txt.contains("--include-memory-md"));
        }
        CtlDispatch::Plugin { .. } => panic!("expected in-process help"),
    }

    // Read-only inspect creates no file and reports available engines including discovered plugin.
    let inspect = run_ctl_json(&layout, &["session", "config", "cli:t1"]);
    assert_eq!(inspect["updated"], false);
    assert!(inspect["config"].is_null());
    let engines: Vec<&str> = inspect["available_engines"]
        .as_array()
        .expect("available_engines array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(engines.contains(&"openai-responses"));
    assert!(engines.contains(&"openai"));
    assert!(engines.contains(&"anthropic"));
    assert!(engines.contains(&"mock-cli"));
    assert!(
        !layout.threads_dir().join("cli_t1.json").exists(),
        "read-only inspect must not create thread files"
    );

    // Mutate all settings; note `--effort none` is preserved (NOT cleared!).
    let alt_str = alt_dir.display().to_string();
    let set = run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:t1",
            "--engine",
            "openai",
            "--model",
            "deepseek-reasoner",
            "--effort",
            "none",
            "--service-tier",
            "fast",
            "--api-url",
            "https://api.deepseek.com/v1",
            "--api-key-env",
            "DEEPSEEK_API_KEY",
            "--fallback-engine",
            "mock-cli",
            "--fallback-model",
            "fb-m",
            "--fallback-effort",
            "low",
            "--workdir",
            &alt_str,
            "--subagent-engine",
            "anthropic",
            "--subagent-model",
            "claude-sonnet-4-6",
            "--subagent-effort",
            "medium",
            "--max-tool-steps",
            "12",
            "--turn-timeout-secs",
            "180",
            "--max-tokens",
            "4096",
            "--max-history-chars",
            "50000",
            "--system-append",
            "Reply concisely.",
            "--ephemeral",
            "true",
            "--include-memory-md",
            "false",
            "--parent-addr",
            "cli:parent",
            "--stream",
            "false",
        ],
    );
    assert_eq!(set["updated"], true);
    assert!(
        set.get("warnings").is_none(),
        "no warnings when all valid: {set}"
    );
    let cfg = &set["config"];
    assert_eq!(cfg["engine"], "openai");
    assert_eq!(cfg["model"], "deepseek-reasoner");
    assert_eq!(cfg["effort"], "none");
    assert_eq!(cfg["service_tier"], "fast");
    assert_eq!(cfg["api_url"], "https://api.deepseek.com/v1");
    assert_eq!(cfg["api_key_env"], "DEEPSEEK_API_KEY");
    assert_eq!(cfg["fallback_engine"], "mock-cli");
    assert_eq!(cfg["fallback_model"], "fb-m");
    assert_eq!(cfg["fallback_effort"], "low");
    assert_eq!(cfg["workdir"], alt_str);
    assert_eq!(cfg["subagent_engine"], "anthropic");
    assert_eq!(cfg["subagent_model"], "claude-sonnet-4-6");
    assert_eq!(cfg["subagent_effort"], "medium");
    assert_eq!(cfg["max_tool_steps"], 12);
    assert_eq!(cfg["turn_timeout_secs"], 180);
    assert_eq!(cfg["max_tokens"], 4096);
    assert_eq!(cfg["max_history_chars"], 50000);
    assert_eq!(cfg["system_append"], "Reply concisely.");
    assert_eq!(cfg["ephemeral"], true);
    assert_eq!(cfg["include_memory_md"], false);
    assert_eq!(cfg["parent_addr"], "cli:parent");
    assert_eq!(cfg["stream"], false);

    // `sessions`, `session <addr>`, and `status` (when called from that thread) surface `config`!
    let detail = run_ctl_json(&layout, &["session", "cli:t1"]);
    assert_eq!(detail["config"]["model"], "deepseek-reasoner");
    let list = run_ctl_json(&layout, &["sessions"]);
    assert_eq!(list["sessions"][0]["config"]["engine"], "openai");
    let status_for_t1: Value =
        match dispatch_ctl(&layout, &["status".into()], Some("cli:t1")).expect("status for t1") {
            CtlDispatch::InProcess(txt) => serde_json::from_str(&txt).expect("json"),
            CtlDispatch::Plugin { .. } => panic!("expected in-process status"),
        };
    assert_eq!(status_for_t1["runtime"]["engine"], "openai");
    assert_eq!(status_for_t1["runtime"]["model"], "deepseek-reasoner");
    assert_eq!(status_for_t1["runtime"]["effort"], "none");
    assert_eq!(status_for_t1["runtime"]["service_tier"], "fast");
    assert_eq!(status_for_t1["workdir"], alt_str);
    assert_eq!(status_for_t1["subagents"]["engine"], "anthropic");
    assert_eq!(status_for_t1["thread_config"]["model"], "deepseek-reasoner");

    // Individual fields clear cleanly via `inherit`, `default`, `clear`.
    let cleared = run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:t1",
            "--effort",
            "inherit",
            "--service-tier",
            "default",
            "--system-append",
            "clear",
        ],
    );
    assert!(cleared["config"].get("effort").is_none());
    assert!(cleared["config"].get("service_tier").is_none());
    assert!(cleared["config"].get("system_append").is_none());
    assert_eq!(cleared["config"]["model"], "deepseek-reasoner");

    // `--reset` clears everything back to null.
    let reset = run_ctl_json(&layout, &["session", "config", "cli:t1", "--reset"]);
    assert_eq!(reset["updated"], true);
    assert!(reset["config"].is_null());

    // Warnings surface when env var is missing or custom api_url lacks --model.
    let warned = run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:t2",
            "--api-url",
            "https://api.example.com/v1",
            "--api-key-env",
            "UNSET_ENV_VAR_42",
        ],
    );
    let warnings = warned["warnings"].as_array().expect("warnings array");
    assert_eq!(warnings.len(), 2);

    // Invalid inputs are strictly rejected.
    assert!(run_ctl_err(
        &layout,
        &["session", "config", "cli:t1", "--engine", "bogus"]
    )
    .contains("unknown engine"));
    assert!(run_ctl_err(
        &layout,
        &[
            "session",
            "config",
            "cli:t1",
            "--api-key-env",
            "sk-live-secret"
        ]
    )
    .contains("api_key_env"));
    assert!(run_ctl_err(
        &layout,
        &["session", "config", "cli:t1", "--api-url", "ftp://bad.host"]
    )
    .contains("http://"));
    assert!(run_ctl_err(
        &layout,
        &["session", "config", "cli:t1", "--max-history-chars", "100"]
    )
    .contains("12000"));
    assert!(run_ctl_err(
        &layout,
        &["session", "config", "cli:t1", "--max-tool-steps", "0"]
    )
    .contains("positive"));
    assert!(run_ctl_err(
        &layout,
        &["session", "config", "cli:t1", "--ephemeral", "maybe"]
    )
    .contains("true|false|inherit"));

    let _ = fs::remove_dir_all(layout.root());
}

#[derive(Debug, Clone)]
struct RecordedTurn {
    addr: String,
    session_id: Option<String>,
    workdir: PathBuf,
    system: Option<String>,
    prompt: String,
    env: Vec<(String, String)>,
}

impl RecordedTurn {
    fn env_val(&self, key: &str) -> Option<&str> {
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[test]
fn multi_thread_same_agent_runs_different_models_engines_workdirs_and_self_config() {
    let layout = temp_layout("multi-thread");
    fs::write(layout.identity_path(), "You are Cook.").expect("identity");
    fs::write(
        layout.memory_cache_path(),
        "- Shared durable memory fact: project codename is Miombo.",
    )
    .expect("memory.md");
    install_mock_cli_engine(&layout, "mock-cli");
    let alt_workdir = layout.root().join("repo-b");
    fs::create_dir_all(&alt_workdir).expect("alt workdir");

    let recorded: Arc<Mutex<Vec<RecordedTurn>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_clone = Arc::clone(&recorded);
    let layout_for_self_cfg = layout.clone();
    let self_cfg_done = Arc::new(AtomicBool::new(false));
    let self_cfg_flag = Arc::clone(&self_cfg_done);

    let default_engine: Arc<dyn Engine> =
        Arc::new(MockEngine::from_fn(move |req: &TurnRequest<'_>| {
            let addr = req
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == "COOK_ADDR")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            rec_clone.lock().expect("rec").push(RecordedTurn {
                addr: addr.clone(),
                session_id: req.session_id.map(str::to_string),
                workdir: req.workdir.to_path_buf(),
                system: req.system.map(str::to_string),
                prompt: req.prompt.to_string(),
                env: req.env.to_vec(),
            });

            // Simulate conversational self-configuration mid-turn on `cli:self-cfg`!
            if addr == "cli:self-cfg" && !self_cfg_flag.swap(true, Ordering::SeqCst) {
                let _ = dispatch_ctl(
                    &layout_for_self_cfg,
                    &[
                        "session".into(),
                        "config".into(),
                        addr.clone(),
                        "--model".into(),
                        "o4-mini".into(),
                        "--effort".into(),
                        "low".into(),
                        "--system-append".into(),
                        "Be ultra terse.".into(),
                    ],
                    None,
                )
                .expect("mid-turn self-config");
            }

            let served_model = req
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == "COOK_MODEL")
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| "mock".into());
            Ok(TurnResult {
                response: format!("default-ok:{addr}:{served_model}"),
                session_id: req
                    .session_id
                    .map(str::to_string)
                    .or_else(|| Some(next_id("def"))),
                served_model: Some(served_model),
                usage: None,
                ..TurnResult::default()
            })
        }));

    // Configure Thread B (`cli:tuned`) and Thread C (`cli:plugin`) and Thread E (`cli:broken`) before sending.
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:tuned",
            "--model",
            "gpt-6.3-astra",
            "--effort",
            "xhigh",
            "--service-tier",
            "fast",
            "--workdir",
            &alt_workdir.display().to_string(),
            "--system-append",
            "Answer in haiku.",
            "--include-memory-md",
            "false",
            "--ephemeral",
            "true",
            "--subagent-engine",
            "openai",
            "--subagent-model",
            "gpt-5.4-mini",
            "--subagent-effort",
            "low",
            "--max-tool-steps",
            "15",
            "--turn-timeout-secs",
            "240",
            "--max-tokens",
            "2048",
            "--max-history-chars",
            "32000",
        ],
    );
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:plugin",
            "--engine",
            "mock-cli",
            "--model",
            "claude-opus-4-6",
            "--effort",
            "max",
        ],
    );
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:broken",
            "--engine",
            "openai",
            "--api-url",
            "https://api.example.com/v1",
            "--api-key-env",
            "DEFINITELY_MISSING_TEST_KEY_999",
            "--model",
            "m-x",
        ],
    );

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let k_layout = layout.clone();
    let handle = thread::spawn(move || run_kernel(k_layout, default_engine, stop_bg));
    wait_ready(&layout);

    let inbox = InboxSpool::new(layout.inbox_dir());
    let addr_a = Address::try_new("cli:default").expect("a");
    let addr_b = Address::try_new("cli:tuned").expect("b");
    let addr_c = Address::try_new("cli:plugin").expect("c");
    let addr_d = Address::try_new("cli:self-cfg").expect("d");
    let addr_e = Address::try_new("cli:broken").expect("e");

    // Round 1 across all 5 threads on the SAME Cook agent.
    push_msg(&inbox, &addr_a, "ev-a1", "hello default");
    push_msg(&inbox, &addr_b, "ev-b1", "hello tuned 1");
    push_msg(&inbox, &addr_c, "ev-c1", "hello plugin");
    push_msg(&inbox, &addr_d, "ev-d1", "switch yourself to o4-mini");
    push_msg(&inbox, &addr_e, "ev-e1", "broken thread msg");

    let r1 = wait_outbox_finals(&layout, "cli", 5, Duration::from_secs(10));
    assert_eq!(r1.len(), 5, "expected 5 round-1 replies, got {r1:?}");

    let reply_c1 = r1
        .iter()
        .find(|m| m.addr == addr_c)
        .expect("plugin reply")
        .text
        .clone();
    assert!(
        reply_c1.contains("plugin=mock-cli")
            && reply_c1.contains("model=claude-opus-4-6")
            && reply_c1.contains("effort=max"),
        "unexpected plugin reply: {reply_c1}"
    );
    let reply_e1 = r1.iter().find(|m| m.addr == addr_e).expect("broken reply");
    assert_eq!(reply_e1.disposition.as_deref(), Some("failed"));
    assert!(
        reply_e1.text.contains("thread configuration error"),
        "unexpected error reply: {}",
        reply_e1.text
    );

    // Round 2:
    // - Thread B (`ephemeral=true`) should start fresh with session_id=None again.
    // - Thread D (`self-cfg`) should now run with o4-mini + updated [Runtime] + [Thread Instructions].
    // - Switch Thread C from `mock-cli` back to default engine (`--engine inherit`) and verify
    //   rollover continuity from events.jsonl kicks in!
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:plugin",
            "--engine",
            "inherit",
            "--model",
            "inherit",
            "--effort",
            "inherit",
        ],
    );
    push_msg(&inbox, &addr_b, "ev-b2", "hello tuned 2");
    push_msg(&inbox, &addr_d, "ev-d2", "second turn after self-config");
    push_msg(&inbox, &addr_c, "ev-c2", "now back on default engine");

    let r2 = wait_outbox_finals(&layout, "cli", 8, Duration::from_secs(10));
    assert_eq!(r2.len(), 8, "expected 8 total replies, got {r2:?}");

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join().expect("kernel join");

    let turns = recorded.lock().expect("turns").clone();

    // Verify Thread A (default).
    let ta = turns.iter().find(|t| t.addr == "cli:default").expect("ta");
    assert_eq!(ta.workdir, layout.workspace_dir());
    let sys_a = ta.system.as_deref().expect("sys_a");
    assert!(sys_a.contains("project codename is Miombo"));
    assert!(sys_a.contains("cook ctl session config"));
    assert!(ta.env_val("COOK_MODEL").is_none());

    // Verify Thread B (heavily overridden + ephemeral + no memory.md).
    let tbs: Vec<&RecordedTurn> = turns.iter().filter(|t| t.addr == "cli:tuned").collect();
    assert_eq!(tbs.len(), 2);
    for tb in &tbs {
        assert_eq!(
            tb.session_id, None,
            "ephemeral thread must never resume session"
        );
        assert_eq!(tb.workdir, alt_workdir);
        assert_eq!(tb.env_val("COOK_MODEL"), Some("gpt-6.3-astra"));
        assert_eq!(tb.env_val("COOK_EFFORT"), Some("xhigh"));
        assert_eq!(tb.env_val("COOK_SERVICE_TIER"), Some("fast"));
        assert_eq!(tb.env_val("COOK_EPHEMERAL_SESSION"), Some("1"));
        assert_eq!(tb.env_val("COOK_SUBAGENT_ENGINE"), Some("openai"));
        assert_eq!(tb.env_val("COOK_SUBAGENT_MODEL"), Some("gpt-5.4-mini"));
        assert_eq!(tb.env_val("COOK_SUBAGENT_EFFORT"), Some("low"));
        assert_eq!(tb.env_val("COOK_MAX_TOOL_STEPS"), Some("15"));
        assert_eq!(tb.env_val("COOK_TURN_TIMEOUT_SECS"), Some("240"));
        assert_eq!(tb.env_val("COOK_MAX_TOKENS"), Some("2048"));
        assert_eq!(tb.env_val("COOK_MAX_HISTORY_CHARS"), Some("32000"));
        let sys_b = tb.system.as_deref().expect("sys_b");
        assert!(sys_b.contains("model=gpt-6.3-astra"));
        assert!(sys_b.contains("effort=xhigh"));
        assert!(sys_b.contains("service_tier=fast"));
        assert!(sys_b.contains("subagents=openai/gpt-5.4-mini/low"));
        assert!(sys_b.contains("[Thread Instructions]\nAnswer in haiku."));
        assert!(
            !sys_b.contains("project codename is Miombo"),
            "include_memory_md=false must omit memory.md"
        );
    }

    // Verify Thread D (mid-turn self-config persisted and took effect on turn 2!).
    let tds: Vec<&RecordedTurn> = turns.iter().filter(|t| t.addr == "cli:self-cfg").collect();
    assert_eq!(tds.len(), 2);
    assert!(tds[0].env_val("COOK_MODEL").is_none());
    assert_eq!(tds[1].env_val("COOK_MODEL"), Some("o4-mini"));
    assert_eq!(tds[1].env_val("COOK_EFFORT"), Some("low"));
    assert!(
        tds[1].session_id.is_some(),
        "model change on same engine keeps existing session"
    );
    let sys_d2 = tds[1]
        .system
        .as_deref()
        .expect("system prompt must re-inject when thread config changes prompt_hash");
    assert!(sys_d2.contains("model=o4-mini"));
    assert!(sys_d2.contains("effort=low"));
    assert!(sys_d2.contains("[Thread Instructions]\nBe ultra terse."));

    // Verify Thread C switch from `mock-cli` -> default engine rolled over cleanly with continuity!
    let tc2 = turns
        .iter()
        .find(|t| t.addr == "cli:plugin")
        .expect("tc2 on default engine");
    assert_eq!(
        tc2.session_id, None,
        "engine switch must not resume old CLI plugin session"
    );
    assert!(
        tc2.prompt.contains("Thread continuity"),
        "engine switch must carry rollover continuity from events.jsonl: {}",
        tc2.prompt
    );
    assert!(tc2.prompt.contains("hello plugin"));

    let _ = fs::remove_dir_all(layout.root());
}

#[derive(Debug, Clone)]
struct HttpCapture {
    path: String,
    auth: Option<String>,
    body: Value,
}

fn spawn_api_mock(
    expected_requests: usize,
) -> (String, Arc<Mutex<Vec<HttpCapture>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let captures = Arc::new(Mutex::new(Vec::new()));
    let cap_bg = Arc::clone(&captures);

    let handle = thread::spawn(move || {
        let mut handled = 0;
        while handled < expected_requests {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut writer = stream;
            while handled < expected_requests {
                let mut req_line = String::new();
                match reader.read_line(&mut req_line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut auth = None;
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        let kl = k.trim().to_ascii_lowercase();
                        let vt = v.trim().to_string();
                        if kl == "content-length" {
                            content_len = vt.parse().unwrap_or(0);
                        } else if kl == "authorization" {
                            auth = Some(vt);
                        }
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
                    break;
                }
                let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
                let model = body
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let reply_text = format!("api-reply:{}:{model}", handled + 1);
                cap_bg.lock().expect("cap").push(HttpCapture {
                    path: path.clone(),
                    auth,
                    body,
                });

                let sse = if path.ends_with("/responses") {
                    format!(
                        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
                        json!({"type": "response.output_text.delta", "delta": reply_text}),
                        json!({
                            "type": "response.completed",
                            "response": {
                                "status": "completed",
                                "model": model,
                                "output": [{
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [{"type": "output_text", "text": reply_text}]
                                }],
                                "usage": {"input_tokens": 10, "output_tokens": 5}
                            }
                        }),
                    )
                } else {
                    format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        json!({
                            "id": "chatcmpl-1",
                            "model": model,
                            "choices": [{"index": 0, "delta": {"content": reply_text}, "finish_reason": null}]
                        }),
                        json!({
                            "id": "chatcmpl-1",
                            "model": model,
                            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                        }),
                    )
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                    sse.len()
                );
                if writer.write_all(head.as_bytes()).is_err()
                    || writer.write_all(sse.as_bytes()).is_err()
                    || writer.flush().is_err()
                {
                    break;
                }
                handled += 1;
            }
        }
    });
    (format!("http://{addr}/v1"), captures, handle)
}

#[test]
fn api_engine_direct_multi_provider_and_point_in_time_fork_at() {
    let layout = temp_layout("api-fork");
    let (base_url, captures, http_handle) = spawn_api_mock(5);

    fs::write(
        layout.env_path(),
        format!(
            "ALT_PROVIDER_KEY=alt-secret-42\nCOOK_ENGINE=openai-responses\nCOOK_API_URL={base_url}\n"
        ),
    )
    .expect(".env");

    let mut primary_cfg = ApiConfig::new(
        ApiProtocol::OpenAiResponses,
        &base_url,
        "primary-secret-1",
        "gpt-5.4",
        layout.clone(),
    );
    primary_cfg.effort = Some("high".into());
    let primary_engine: Arc<dyn Engine> = Arc::new(ApiEngine::new(primary_cfg));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let k_layout = layout.clone();
    let kernel_handle = thread::spawn(move || run_kernel(k_layout, primary_engine, stop_bg));
    wait_ready(&layout);

    let inbox = InboxSpool::new(layout.inbox_dir());
    let main_addr = Address::try_new("cli:main").expect("main");

    // 3 sequential turns on `cli:main` to populate 3 distinct `turn_marks`.
    push_msg(&inbox, &main_addr, "ev-t1", "turn one alpha");
    assert_eq!(
        wait_outbox_finals(&layout, "cli", 1, Duration::from_secs(10)).len(),
        1
    );
    push_msg(&inbox, &main_addr, "ev-t2", "turn two beta");
    assert_eq!(
        wait_outbox_finals(&layout, "cli", 2, Duration::from_secs(10)).len(),
        2
    );
    push_msg(&inbox, &main_addr, "ev-t3", "turn three gamma");
    assert_eq!(
        wait_outbox_finals(&layout, "cli", 3, Duration::from_secs(10)).len(),
        3
    );

    let main_detail = run_ctl_json(&layout, &["session", "cli:main"]);
    let main_sid = main_detail["session_id"]
        .as_str()
        .expect("main sid")
        .to_string();
    let marks = main_detail["turn_marks"].as_array().expect("turn_marks");
    assert_eq!(marks.len(), 3, "expected 3 turn_marks: {marks:?}");
    assert_eq!(marks[0]["event_id"], "ev-t1");
    assert_eq!(marks[1]["event_id"], "ev-t2");
    assert_eq!(marks[2]["event_id"], "ev-t3");

    // Point-in-time fork by event_id (`--at ev-t2`) excludes turn 3 and sets parent_addr!
    let fork_by_id = run_ctl_json(
        &layout,
        &[
            "session",
            "fork",
            "cli:main",
            "cli:branch-id",
            "--at",
            "ev-t2",
        ],
    );
    assert_eq!(fork_by_id["forked"], true);
    assert_eq!(fork_by_id["parent_addr"], "cli:main");
    assert_eq!(fork_by_id["forked_at"]["event_id"], "ev-t2");
    assert_eq!(fork_by_id["forked_at"]["turn"], 2);
    let branch_id_detail = run_ctl_json(&layout, &["session", "cli:branch-id"]);
    assert_eq!(branch_id_detail["config"]["parent_addr"], "cli:main");
    assert_eq!(
        branch_id_detail["turn_marks"]
            .as_array()
            .expect("marks")
            .len(),
        2
    );
    let branch_id_raw = fs::read_to_string(
        layout.session_path(branch_id_detail["session_id"].as_str().expect("sid")),
    )
    .expect("read branch session");
    assert!(branch_id_raw.contains("turn one alpha"));
    assert!(branch_id_raw.contains("turn two beta"));
    assert!(
        !branch_id_raw.contains("turn three gamma"),
        "fork --at ev-t2 must not contain turn 3"
    );

    // Point-in-time fork by 1-based turn number (`--at 1`) keeps only turn 1.
    let fork_by_num = run_ctl_json(
        &layout,
        &["session", "fork", "cli:main", "cli:branch-num", "--at", "1"],
    );
    assert_eq!(fork_by_num["forked_at"]["event_id"], "ev-t1");
    let branch_num_raw =
        fs::read_to_string(layout.session_path(fork_by_num["session_id"].as_str().expect("sid")))
            .expect("read branch-num");
    assert!(branch_num_raw.contains("turn one alpha"));
    assert!(!branch_num_raw.contains("turn two beta"));

    // Invalid `--at` target returns clear error listing available turns.
    let bad_at = run_ctl_err(
        &layout,
        &["session", "fork", "cli:main", "cli:bad", "--at", "ev-nope"],
    );
    assert!(bad_at.contains("ev-t1") && bad_at.contains("ev-t2"));

    // Request #4: Switch `cli:main` to a new model + `effort=none` + `service_tier=priority`
    // on the SAME Responses engine -> keeps same `session_id` (KV cache prefix preserved!).
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:main",
            "--model",
            "gpt-6.3-astra",
            "--effort",
            "none",
            "--service-tier",
            "priority",
        ],
    );
    push_msg(&inbox, &main_addr, "ev-t4", "turn four astra");
    assert_eq!(
        wait_outbox_finals(&layout, "cli", 4, Duration::from_secs(10)).len(),
        4
    );
    let main_after = run_ctl_json(&layout, &["session", "cli:main"]);
    assert_eq!(
        main_after["session_id"].as_str(),
        Some(main_sid.as_str()),
        "switching model/effort on same engine must preserve session_id"
    );

    // Request #5: Route `cli:branch-id` to OpenAI Chat Completions (`openai`) with custom
    // `api_url` + `ALT_PROVIDER_KEY` + arbitrary model ID (`custom-deepseek-r1`) + `service_tier=fast`!
    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:branch-id",
            "--engine",
            "openai",
            "--api-url",
            &base_url,
            "--api-key-env",
            "ALT_PROVIDER_KEY",
            "--model",
            "custom-deepseek-r1",
            "--effort",
            "none",
            "--service-tier",
            "fast",
        ],
    );
    let branch_addr = Address::try_new("cli:branch-id").expect("branch");
    push_msg(&inbox, &branch_addr, "ev-b1", "branch question");
    assert_eq!(
        wait_outbox_finals(&layout, "cli", 5, Duration::from_secs(10)).len(),
        5
    );

    stop.store(true, Ordering::SeqCst);
    let _ = kernel_handle.join().expect("kernel join");
    http_handle.join().expect("http join");

    let reqs = captures.lock().expect("captures").clone();
    assert_eq!(reqs.len(), 5);

    // Request 4 (main thread, Responses API override):
    assert_eq!(reqs[3].path, "/v1/responses");
    assert_eq!(reqs[3].auth.as_deref(), Some("Bearer primary-secret-1"));
    assert_eq!(reqs[3].body["model"], "gpt-6.3-astra");
    assert_eq!(reqs[3].body["reasoning"]["effort"], "none");
    assert_eq!(reqs[3].body["service_tier"], "priority");

    // Request 5 (branch thread, custom OpenAI-compatible provider + alt API key + parent_addr in [Runtime]):
    assert_eq!(reqs[4].path, "/v1/chat/completions");
    assert_eq!(reqs[4].auth.as_deref(), Some("Bearer alt-secret-42"));
    assert_eq!(reqs[4].body["model"], "custom-deepseek-r1");
    assert_eq!(reqs[4].body["reasoning_effort"], "none");
    assert_eq!(reqs[4].body["service_tier"], "fast");
    let sys_msg = reqs[4].body["messages"][0]["content"]
        .as_str()
        .expect("system message");
    assert!(
        sys_msg.contains("parent=cli:main"),
        "forked thread [Runtime] should expose parent_addr: {sys_msg}"
    );

    // Ensure no secret value ever leaked into state/threads/!
    for entry in fs::read_dir(layout.threads_dir()).expect("threads dir") {
        let path: PathBuf = entry.expect("entry").path();
        if Path::new(&path).extension().and_then(|e| e.to_str()) == Some("json") {
            let content = fs::read_to_string(&path).expect("read thread json");
            assert!(!content.contains("alt-secret-42"), "raw API key leaked!");
            assert!(!content.contains("primary-secret-1"), "raw API key leaked!");
        }
    }

    // Verify `session compact` preserves per-thread config on the compacted thread.
    let compacted = run_ctl_json(
        &layout,
        &[
            "session",
            "compact",
            "cli:main",
            "Curated summary checkpoint.",
        ],
    );
    assert_eq!(compacted["compacted"], true);
    let main_after_compact = run_ctl_json(&layout, &["session", "cli:main"]);
    assert_eq!(main_after_compact["config"]["model"], "gpt-6.3-astra");
    assert_eq!(main_after_compact["config"]["service_tier"], "priority");

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn thread_fallback_override_recovers_primary_failure_and_preserves_session() {
    let layout = temp_layout("thread-fallback");
    install_mock_cli_engine(&layout, "mock-fb");

    let primary_engine: Arc<dyn Engine> = Arc::new(MockEngine::from_fn(|_req| {
        Err(cook::error::Error::msg(
            "HTTP 429 rate limit exceeded: quota exhausted",
        ))
    }));

    let addr = Address::try_new("cli:fb-thread").expect("addr");
    ThreadStore::new(layout.threads_dir())
        .save(&ThreadRecord {
            addr: addr.clone(),
            session_id: Some("pri-sid-preserved".into()),
            last_model: Some("gpt-5.4".into()),
            updated_ms: now_ms(),
            usage: None,
            revision: 0,
            engine: Some("mock".into()),
            prompt_hash: Some(123),
            fallback_catchup: None,
            config: None,
        })
        .expect("seed primary");

    run_ctl_json(
        &layout,
        &[
            "session",
            "config",
            "cli:fb-thread",
            "--fallback-engine",
            "mock-fb",
            "--fallback-model",
            "fb-override-model",
            "--fallback-effort",
            "low",
        ],
    );

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let k_layout = layout.clone();
    let handle = thread::spawn(move || run_kernel(k_layout, primary_engine, stop_bg));
    wait_ready(&layout);

    let inbox = InboxSpool::new(layout.inbox_dir());
    push_msg(&inbox, &addr, "ev-fb1", "trigger failover");
    let replies = wait_outbox_finals(&layout, "cli", 1, Duration::from_secs(10));
    assert_eq!(replies.len(), 1);
    assert!(
        replies[0].text.contains("model=fb-override-model")
            && replies[0].text.contains("effort=low"),
        "expected per-thread fallback override reply, got: {}",
        replies[0].text
    );

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join().expect("kernel join");

    // Primary session_id and thread config must remain intact after 1-hop fallback.
    let after = ThreadStore::new(layout.threads_dir())
        .load(&addr)
        .expect("load")
        .expect("record");
    assert_eq!(after.session_id.as_deref(), Some("pri-sid-preserved"));
    assert_eq!(
        after
            .config
            .as_ref()
            .and_then(|c| c.fallback_engine.as_deref()),
        Some("mock-fb")
    );
    assert!(
        after
            .fallback_catchup
            .as_deref()
            .is_some_and(|c| c.contains("trigger failover")),
        "fallback catchup should record intervening turn"
    );

    let _ = fs::remove_dir_all(layout.root());
}
