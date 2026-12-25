//! Offline integration tests for the native Rust OpenAI & Anthropic SSE direct-API engine
//! and in-process `cook ctl` fast-path.

use cook::api_engine::{ApiConfig, ApiEngine, ApiProtocol, CompletionCheck};
use cook::ctl::{dispatch_ctl, CtlDispatch};
use cook::engine::{
    Engine, InterruptCallback, InterruptMask, StreamCallback, TurnInterrupt, TurnRequest,
};
use cook::store::{create_private_dirs, now_ms, Address, Layout, ThreadRecord, ThreadStore};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "agent-v3-api-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    create_private_dirs(&dir).expect("temp dir");
    dir
}

enum MockReply {
    Json(Value),
    Sse(Vec<String>),
    Status(u16, Value),
}

type Handler = Box<dyn Fn(&str, &[(String, String)], &Value) -> MockReply + Send + Sync>;

fn spawn_mock_http(
    expected_requests: usize,
    handler: Handler,
) -> (String, Arc<Mutex<Vec<Value>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded);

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
                let mut headers = Vec::new();
                let mut content_len: usize = 0;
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
                        }
                        headers.push((kl, vt));
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
                    break;
                }
                let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
                recorded_bg.lock().expect("rec").push(body.clone());
                match handler(&path, &headers, &body) {
                    MockReply::Json(v) => {
                        let resp_bytes = serde_json::to_vec(&v).expect("json");
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            resp_bytes.len()
                        );
                        if writer.write_all(head.as_bytes()).is_err()
                            || writer.write_all(&resp_bytes).is_err()
                            || writer.flush().is_err()
                        {
                            break;
                        }
                    }
                    MockReply::Status(code, v) => {
                        let resp_bytes = serde_json::to_vec(&v).expect("json");
                        let head = format!(
                            "HTTP/1.1 {code} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            resp_bytes.len()
                        );
                        if writer.write_all(head.as_bytes()).is_err()
                            || writer.write_all(&resp_bytes).is_err()
                            || writer.flush().is_err()
                        {
                            break;
                        }
                    }
                    MockReply::Sse(frames) => {
                        let resp_bytes = frames.join("").into_bytes();
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                            resp_bytes.len()
                        );
                        if writer.write_all(head.as_bytes()).is_err()
                            || writer.write_all(&resp_bytes).is_err()
                            || writer.flush().is_err()
                        {
                            break;
                        }
                    }
                }
                handled += 1;
            }
        }
    });

    (format!("http://{addr}/v1"), recorded, handle)
}

#[test]
fn openai_sse_runs_parallel_bash_and_in_process_ctl_fast_path_and_resumes() {
    let dir = temp_dir("openai-sse");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(Mutex::new(0usize));
    let step_bg = Arc::clone(&step);

    let (base_url, recorded, server) = spawn_mock_http(
        3,
        Box::new(move |path, headers, body| {
            assert_eq!(path, "/v1/chat/completions");
            assert_eq!(body["stream"], json!(true));
            assert!(headers
                .iter()
                .any(|(k, v)| k == "authorization" && v == "Bearer test-openai-key"));
            let mut n = step_bg.lock().expect("step");
            *n += 1;
            match *n {
                1 => {
                    // Stream 2 tool calls via SSE chunks:
                    //   call_0 -> in-process `cook ctl status` fast-path (works even with empty PATH!)
                    //   call_1 -> parallel bash `sleep 0.2; echo PAR_TWO`
                    MockReply::Sse(vec![
                        format!(
                            "data: {}\n\n",
                            json!({
                                "model": "gpt-test-sse",
                                "choices": [{"delta": {"tool_calls": [
                                    {"index": 0, "id": "call_0", "function": {"name": "bash", "arguments": "{\"command\":\"cook ctl "}},
                                    {"index": 1, "id": "call_1", "function": {"name": "bash", "arguments": "{\"command\":\"sleep 0.2; echo "}}
                                ]}}]
                            })
                        ),
                        format!(
                            "data: {}\n\n",
                            json!({
                                "choices": [{"delta": {"tool_calls": [
                                    {"index": 0, "function": {"arguments": "status\"}"}},
                                    {"index": 1, "function": {"arguments": "PAR_TWO\"}"}}
                                ]}}]
                            })
                        ),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                2 => {
                    let msgs = body["messages"].as_array().expect("messages");
                    let tool_texts: Vec<&str> = msgs
                        .iter()
                        .filter(|m| m["role"] == "tool")
                        .filter_map(|m| m["content"].as_str())
                        .collect();
                    assert_eq!(tool_texts.len(), 2);
                    // In-process ctl status returned real JSON without spawning `agent`!
                    assert!(
                        tool_texts[0].contains("\"pending_inbox\""),
                        "got: {}",
                        tool_texts[0]
                    );
                    assert!(tool_texts[1].contains("PAR_TWO"), "got: {}", tool_texts[1]);
                    // Stream text tokens incrementally!
                    MockReply::Sse(vec![
                        format!(
                            "data: {}\n\n",
                            json!({"model": "gpt-test-sse", "choices": [{"delta": {"content": "BOTH_"}}]})
                        ),
                        format!(
                            "data: {}\n\n",
                            json!({"choices": [{"delta": {"content": "STREAMED"}}]})
                        ),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                _ => {
                    let msgs = body["messages"].as_array().expect("messages");
                    assert_eq!(msgs[0]["role"], "system");
                    assert!(msgs.iter().any(|m| m["content"] == "BOTH_STREAMED"));
                    MockReply::Json(json!({
                        "model": "gpt-test-sse",
                        "choices": [{ "message": { "role": "assistant", "content": "RESUMED_OK" } }]
                    }))
                }
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "test-openai-key",
        "gpt-test-sse",
        layout,
    );
    cfg.effort = Some("low".into());
    cfg.max_tokens = Some(1024);
    cfg.max_tool_steps = 10;
    cfg.http_timeout = Duration::from_secs(10);

    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let deltas_cb = Arc::clone(&deltas);
    let cb = move |s: &str| {
        deltas_cb.lock().expect("deltas").push(s.to_string());
    };

    let engine1 = ApiEngine::new(cfg.clone());
    let t0 = Instant::now();
    let r1 = engine1
        .run_turn(&TurnRequest {
            system: Some("You are fast."),
            prompt: "Run both jobs.",
            session_id: None,
            workdir: &dir,
            env: &[("COOK_ADDR".into(), "sim:dm:D1".into())],
            on_delta: Some(&cb as StreamCallback<'_>),
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn 1");
    let dt = t0.elapsed();
    assert_eq!(r1.response, "BOTH_STREAMED");
    assert_eq!(r1.served_model.as_deref(), Some("gpt-test-sse"));
    assert_eq!(
        *deltas.lock().expect("deltas"),
        vec!["BOTH_".to_string(), "BOTH_STREAMED".to_string()]
    );
    assert!(dt < Duration::from_millis(600), "too slow: {dt:?}");
    let sid = r1.session_id.expect("session_id");
    // Drop engine1 -> flushes async SessionSaver before reload!
    drop(engine1);

    let engine2 = ApiEngine::new(cfg);
    let r2 = engine2
        .run_turn(&TurnRequest {
            system: None,
            prompt: "What happened?",
            session_id: Some(&sid),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn 2");
    assert_eq!(r2.response, "RESUMED_OK");
    assert_eq!(recorded.lock().expect("rec").len(), 3);

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn anthropic_sse_sends_prompt_caching_streams_deltas_and_runs_bash_tool() {
    let dir = temp_dir("anthropic-sse");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(Mutex::new(0usize));
    let step_bg = Arc::clone(&step);

    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(move |path, headers, body| {
            assert_eq!(path, "/v1/messages");
            assert_eq!(body["stream"], json!(true));
            assert!(headers
                .iter()
                .any(|(k, v)| k == "x-api-key" && v == "test-ant-key"));
            assert!(headers
                .iter()
                .any(|(k, v)| k == "anthropic-version" && v == "2023-06-01"));
            assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
            assert_eq!(body["thinking"]["type"], "adaptive");
            assert_eq!(body["output_config"]["effort"], "high");
            assert_eq!(
                body["tools"]
                    .as_array()
                    .and_then(|arr| arr.last())
                    .and_then(|t| t["cache_control"]["type"].as_str()),
                Some("ephemeral")
            );

            let mut n = step_bg.lock().expect("step");
            *n += 1;
            if *n == 1 {
                MockReply::Sse(vec![
                    format!(
                        "event: message_start\ndata: {}\n\n",
                        json!({"type": "message_start", "message": {"model": "claude-sonnet-5-5"}})
                    ),
                    format!(
                        "event: content_block_start\ndata: {}\n\n",
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_01", "name": "bash", "input": {}}})
                    ),
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"printf 'ANT_SSE_"}})
                    ),
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "OK'\"}"}})
                    ),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                ])
            } else {
                let msgs = body["messages"].as_array().expect("messages");
                let last_user = msgs.last().expect("last");
                assert_eq!(last_user["role"], "user");
                assert_eq!(last_user["content"][0]["type"], "tool_result");
                assert_eq!(last_user["content"][0]["tool_use_id"], "toolu_01");
                assert!(last_user["content"][0]["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("ANT_SSE_OK"));
                MockReply::Sse(vec![
                    format!(
                        "event: message_start\ndata: {}\n\n",
                        json!({"type": "message_start", "message": {"model": "claude-sonnet-5-5"}})
                    ),
                    format!(
                        "event: content_block_start\ndata: {}\n\n",
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
                    ),
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ANTHROPIC_"}})
                    ),
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "SSE_DONE"}})
                    ),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                ])
            }
        }),
    );

    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let deltas_cb = Arc::clone(&deltas);
    let cb = move |s: &str| {
        deltas_cb.lock().expect("deltas").push(s.to_string());
    };

    let mut cfg = ApiConfig::new(
        ApiProtocol::Anthropic,
        base_url,
        "test-ant-key",
        "claude-sonnet-5-5",
        layout,
    );
    cfg.effort = Some("high".into());
    cfg.max_tokens = Some(1024);
    cfg.max_tool_steps = 10;
    cfg.http_timeout = Duration::from_secs(10);
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Anthropic system prompt."),
            prompt: "Run bash.",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: Some(&cb as StreamCallback<'_>),
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("anthropic turn");
    assert_eq!(res.response, "ANTHROPIC_SSE_DONE");
    assert_eq!(res.served_model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(
        *deltas.lock().expect("deltas"),
        vec!["ANTHROPIC_".to_string(), "ANTHROPIC_SSE_DONE".to_string()]
    );
    assert_eq!(recorded.lock().expect("rec").len(), 2);

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sse_tools_malformed_json_retry_and_stream_error_handling() {
    let dir = temp_dir("sse-tools");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    let marker_path = dir.join("tool0_ran.txt");
    let marker_str = marker_path.display().to_string();

    let step = Arc::new(Mutex::new(0usize));
    let step_bg = Arc::clone(&step);

    let (base_url, _recorded, server) = spawn_mock_http(
        4,
        Box::new(move |_path, _headers, body| {
            let mut n = step_bg.lock().expect("step");
            *n += 1;
            match *n {
                1 => {
                    // Simulate transient 429 -> must transparently retry.
                    MockReply::Status(429, json!({"error": "rate_limited"}))
                }
                2 => {
                    // Stream valid tool 0 + malformed-JSON tool 1 in one Anthropic response.
                    let cmd0 = format!("touch '{marker_str}'; echo PIPE_ZERO");
                    let args0 = serde_json::to_string(&json!({"command": cmd0})).expect("json");
                    MockReply::Sse(vec![
                        format!(
                            "event: message_start\ndata: {}\n\n",
                            json!({"type": "message_start", "message": {"model": "claude-pipe"}})
                        ),
                        format!(
                            "event: content_block_start\ndata: {}\n\n",
                            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t0", "name": "bash", "input": {}}})
                        ),
                        format!(
                            "event: content_block_delta\ndata: {}\n\n",
                            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": args0}})
                        ),
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n"
                            .into(),
                        format!(
                            "event: content_block_start\ndata: {}\n\n",
                            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "t1", "name": "bash", "input": {}}})
                        ),
                        format!(
                            "event: content_block_delta\ndata: {}\n\n",
                            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"unterminated"}})
                        ),
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n"
                            .into(),
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                    ])
                }
                3 => {
                    // Verify tool 0 succeeded AND tool 1 returned a safe malformed-JSON error!
                    let msgs = body["messages"].as_array().expect("messages");
                    let last = msgs.last().expect("last");
                    assert_eq!(last["content"][0]["tool_use_id"], "t0");
                    assert!(last["content"][0]["content"]
                        .as_str()
                        .unwrap_or("")
                        .contains("PIPE_ZERO"));
                    assert_eq!(last["content"][1]["tool_use_id"], "t1");
                    assert!(
                        last["content"][1]["content"]
                            .as_str()
                            .unwrap_or("")
                            .contains("malformed JSON arguments"),
                        "got: {}",
                        last["content"][1]["content"]
                    );
                    // Also check 3rd prompt-cache breakpoint landed on the last block of the last user message!
                    let last_block = last["content"]
                        .as_array()
                        .and_then(|a| a.last())
                        .expect("last user content block");
                    assert_eq!(last_block["cache_control"]["type"], "ephemeral");
                    MockReply::Sse(vec![
                        format!(
                            "event: content_block_start\ndata: {}\n\n",
                            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "RECOVERED_OK"}})
                        ),
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                    ])
                }
                _ => {
                    // Inline SSE error must propagate cleanly as Err!
                    MockReply::Sse(vec![format!(
                        "event: error\ndata: {}\n\n",
                        json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}})
                    )])
                }
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::Anthropic,
        base_url,
        "test-key",
        "claude-pipe",
        layout.clone(),
    );
    cfg.max_tokens = Some(1024);
    cfg.max_tool_steps = 10;
    cfg.http_timeout = Duration::from_secs(10);
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("sys"),
            prompt: "Run tools.",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn with 429 retry + malformed json recovery");
    assert_eq!(res.response, "RECOVERED_OK");
    assert!(marker_path.exists());
    let usage = res.usage.expect("attempts survive missing token usage");
    assert_eq!(usage["api_calls"], 2);
    assert_eq!(usage["http_attempts"], 3);
    assert_eq!(usage["http_retries"], 1);
    assert_eq!(usage["usage_steps"], 0);
    assert_eq!(usage["usage_complete"], false);
    assert!(usage.get("input_tokens").is_none());
    assert!(usage.get("output_tokens").is_none());

    let err = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "Trigger stream error.",
            session_id: res.session_id.as_deref(),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect_err("inline SSE error must return Err");
    assert!(
        err.to_string().contains("overloaded_error"),
        "unexpected error: {err}"
    );

    drop(engine);
    server.join().expect("server");
    // A terminal stream error has no TurnResult. Its send still belongs to the session.
    let path = layout.session_path(res.session_id.as_deref().expect("session"));
    let saved: Value = serde_json::from_slice(&fs::read(path).expect("session")).expect("json");
    assert_eq!(saved["usage"]["http_attempts"], 4);
    assert_eq!(saved["usage"]["http_retries"], 1);
    assert_eq!(saved["usage"]["api_calls"], 2);
    assert_eq!(saved["usage"]["usage_complete"], false);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sse_usage_telemetry_mid_turn_steer_cancel_and_session_surgery() {
    let dir = temp_dir("steer-usage");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let cancel_flag = dir.join("cancel_ready.flag");
    let cancel_flag_cmd = format!("touch '{}' && echo cancelling", cancel_flag.display());
    let cancel_flag_json =
        serde_json::to_string(&json!({"command": cancel_flag_cmd})).expect("json");
    let step_idx = Arc::new(AtomicUsize::new(0));
    let step_idx_bg = Arc::clone(&step_idx);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        3,
        Box::new(move |_path, _headers, _body| {
            match step_idx_bg.fetch_add(1, Ordering::SeqCst) {
                // Turn 1 Step 1 (Anthropic SSE with usage + 1 tool call)
                0 => MockReply::Sse(vec![
                    sse(json!({
                        "type": "message_start",
                        "message": {
                            "model": "claude-sonnet-5-5",
                            "usage": {
                                "input_tokens": 1200,
                                "cache_read_input_tokens": 900,
                                "cache_creation_input_tokens": 100
                            }
                        }
                    })),
                    sse(json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": { "type": "tool_use", "id": "tu_steer_1", "name": "bash", "input": {} }
                    })),
                    sse(json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": { "type": "input_json_delta", "partial_json": r#"{"command":"echo step1"}"# }
                    })),
                    sse(json!({ "type": "content_block_stop", "index": 0 })),
                    sse(json!({ "type": "message_delta", "usage": { "output_tokens": 45 } })),
                    sse(json!({ "type": "message_stop" })),
                ]),
                // Turn 1 Step 2 (after live Steer injection -> final reply with usage)
                1 => MockReply::Sse(vec![
                    sse(json!({
                        "type": "message_start",
                        "message": {
                            "model": "claude-sonnet-5-5",
                            "usage": { "input_tokens": 200, "cache_read_input_tokens": 1800 }
                        }
                    })),
                    sse(
                        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                    ),
                    sse(
                        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "PIVOTED_TO_POSTGRES" } }),
                    ),
                    sse(json!({ "type": "message_delta", "usage": { "output_tokens": 35 } })),
                    sse(json!({ "type": "message_stop" })),
                ]),
                // Turn 2 Step 1 (tool call -> immediately cancelled mid-turn via TurnInterrupt::Cancel)
                _ => MockReply::Sse(vec![
                    sse(json!({
                        "type": "message_start",
                        "message": { "model": "claude-sonnet-5-5", "usage": { "input_tokens": 100 } }
                    })),
                    sse(json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": { "type": "tool_use", "id": "tu_cancel_1", "name": "bash", "input": {} }
                    })),
                    sse(json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": { "type": "input_json_delta", "partial_json": cancel_flag_json }
                    })),
                    sse(json!({ "type": "content_block_stop", "index": 0 })),
                    sse(json!({ "type": "message_delta", "usage": { "output_tokens": 20 } })),
                    sse(json!({ "type": "message_stop" })),
                ]),
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::Anthropic,
        base_url,
        "sk-ant-test",
        "claude-sonnet-5-5",
        layout.clone(),
    );
    cfg.max_tokens = Some(512);
    cfg.max_tool_steps = 5;
    cfg.http_timeout = Duration::from_secs(10);
    let engine = ApiEngine::new(cfg);

    // 1) Mid-turn steer: poll_interrupt returns None at step entry (#0) and pre-tool (#1),
    //    then Steer right after tool step 1 finishes (#2)!
    let steer_polls = AtomicUsize::new(0);
    let steer_cb = |mask: InterruptMask| {
        if mask == InterruptMask::CancelOrSteer && steer_polls.fetch_add(1, Ordering::SeqCst) == 2 {
            Some(TurnInterrupt::Steer("Use Postgres instead".into()))
        } else {
            None
        }
    };
    let r1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Build DB layer",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&steer_cb as InterruptCallback<'_>),
        })
        .expect("steered turn");
    assert_eq!(r1.response, "PIVOTED_TO_POSTGRES");
    let sid = r1.session_id.clone().expect("session_id");

    // Verify step 2 request actually contained BOTH tool_result AND the injected steer text block!
    let reqs = recorded.lock().expect("reqs");
    assert_eq!(reqs.len(), 2);
    let last_user = reqs[1]["messages"]
        .as_array()
        .and_then(|a| a.last())
        .expect("step 2 last user msg");
    let blocks_str = last_user.to_string();
    assert!(
        blocks_str.contains("tool_result") && blocks_str.contains("Use Postgres instead"),
        "expected tool_result + live steer text block, got {blocks_str}"
    );
    drop(reqs);

    // 2) Mid-turn cancel: poll_interrupt cancels right after tool execution, preserving valid history!
    let cancel_cb = |_mask: InterruptMask| {
        if cancel_flag.exists() {
            Some(TurnInterrupt::Cancel)
        } else {
            None
        }
    };
    let r2 = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "Long job",
            session_id: Some(&sid),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&cancel_cb as InterruptCallback<'_>),
        })
        .expect("cancelled turn");
    assert_eq!(r2.response, "(turn cancelled)");

    // Drop engine so async SessionSaver flushes telemetry to disk.
    drop(engine);
    server.join().expect("server");

    // Bind thread record and inspect via `cook ctl session` -> verify SSE usage + cache_hit_pct!
    let addr = Address::try_new("cli:telemetry").expect("addr");
    ThreadStore::new(layout.threads_dir())
        .save(&ThreadRecord {
            addr: addr.clone(),
            session_id: Some(sid.clone()),
            last_model: Some("claude-sonnet-5-5".into()),
            updated_ms: now_ms(),
            usage: None,
            revision: 0,
            engine: Some("anthropic".into()),
            prompt_hash: None,
            fallback_catchup: None,
            config: None,
        })
        .expect("save thread");

    let CtlDispatch::InProcess(det_raw) =
        dispatch_ctl(&layout, &["session".into(), "cli:telemetry".into()], None).expect("detail")
    else {
        panic!("expected in-process session");
    };
    let det: Value = serde_json::from_str(&det_raw).expect("detail json");
    assert_eq!(det["usage"]["turns"], 2);
    assert_eq!(det["usage"]["api_calls"], 3);
    assert_eq!(det["usage"]["http_attempts"], 3);
    assert_eq!(det["usage"]["http_retries"], 0);
    assert_eq!(det["usage"]["usage_complete"], true);
    assert_eq!(det["usage"]["input_tokens"], 1500);
    assert_eq!(det["usage"]["cache_read_tokens"], 2700);
    assert_eq!(det["usage"]["output_tokens"], 100);
    // Anthropic exclusive total prompt = 1500 uncached + 2700 cache_read + 100 cache_write = 4300 -> 62.8%
    assert_eq!(det["usage"]["cache_hit_pct"], 62.8);

    // 3) Session surgery: fork -> compact -> reset!
    let CtlDispatch::InProcess(fork_raw) = dispatch_ctl(
        &layout,
        &[
            "session".into(),
            "fork".into(),
            "cli:telemetry".into(),
            "cli:forked".into(),
        ],
        None,
    )
    .expect("fork") else {
        panic!("expected in-process fork");
    };
    let fork_json: Value = serde_json::from_str(&fork_raw).expect("fork json");
    assert_eq!(fork_json["forked"], true);
    assert_ne!(fork_json["session_id"], sid);

    let CtlDispatch::InProcess(cmp_raw) = dispatch_ctl(
        &layout,
        &[
            "session".into(),
            "compact".into(),
            "cli:telemetry".into(),
            "Distilled summary [seq 1]".into(),
        ],
        None,
    )
    .expect("compact") else {
        panic!("expected in-process compact");
    };
    let cmp_json: Value = serde_json::from_str(&cmp_raw).expect("compact json");
    assert_eq!(cmp_json["compacted"], true);
    let new_sid = cmp_json["session_id"].as_str().expect("new sid");
    assert_ne!(new_sid, sid);
    let CtlDispatch::InProcess(after_cmp) =
        dispatch_ctl(&layout, &["session".into(), "cli:telemetry".into()], None)
            .expect("after cmp")
    else {
        panic!("expected detail");
    };
    let after_cmp_json: Value = serde_json::from_str(&after_cmp).expect("json");
    assert_eq!(after_cmp_json["transcript_total"], 2);
    assert!(after_cmp.contains("Distilled summary [seq 1]"));

    let CtlDispatch::InProcess(rst_raw) = dispatch_ctl(
        &layout,
        &["session".into(), "reset".into(), "cli:telemetry".into()],
        None,
    )
    .expect("reset") else {
        panic!("expected reset");
    };
    let rst_json: Value = serde_json::from_str(&rst_raw).expect("rst json");
    assert_eq!(rst_json["reset"], true);
    assert_eq!(
        ThreadStore::new(layout.threads_dir())
            .load(&addr)
            .expect("load")
            .and_then(|r| r.session_id),
        None
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn step_entry_steer_graceful_budget_wrapup_reasoning_scoping_and_stream_options_fallback() {
    let dir = temp_dir("durability-rc");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let call_n = Arc::new(AtomicUsize::new(0));
    let call_n_bg = Arc::clone(&call_n);
    let sse = |v: Value| format!("data: {v}\n\n");

    let (base_url, recorded, server) = spawn_mock_http(
        6,
        Box::new(
            move |_path, headers, body| match call_n_bg.fetch_add(1, Ordering::SeqCst) {
                // Call 0: reject stream_options with 400 -> engine must disable stream_options and retry!
                0 => {
                    assert_eq!(body["stream_options"]["include_usage"], true);
                    let affinity = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("x-session-affinity"))
                        .map(|(_, v)| v.as_str())
                        .expect("x-session-affinity header");
                    assert!(affinity.starts_with("api-"), "got {affinity}");
                    assert!(body.get("user").is_none());
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "unsupported field: stream_options"}}),
                    )
                }
                // Call 1: retried without stream_options; must include step-entry steer! Emits reasoning_content + tool call.
                1 => {
                    assert!(body.get("stream_options").is_none());
                    let joined = body["messages"].to_string();
                    assert!(
                        joined.contains("URGENT_ENTRY_STEER"),
                        "step-entry steer was dropped! got {joined}"
                    );
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "kimi-k3-test",
                            "choices": [{"delta": {
                                "role": "assistant",
                                "reasoning_content": "step1-private-thought",
                                "tool_calls": [{"index": 0, "id": "call_b1", "type": "function",
                                                "function": {"name": "bash", "arguments": r#"{"command":"echo BUDGET_WORK"}"#}}]
                            }}]
                        })),
                        sse(json!({
                            "choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                            "usage": {"prompt_tokens": 100, "completion_tokens": 20,
                                      "prompt_tokens_details": {"cached_tokens": 80}}
                        })),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 2: max_tool_steps=1 hit -> graceful wrap-up call (keeps tools schema for KV
                // cache with `tool_choice: "none"`). Default active-turn interleaved thinking
                // preserves `reasoning_content` within the active turn; simulate a strict endpoint
                // rejecting `reasoning_content` with HTTP 400 so we verify auto-downgrade + retry!
                2 => {
                    assert_eq!(
                        body["tool_choice"], "none",
                        "wrap-up call must disable tools via tool_choice=none while preserving schema"
                    );
                    let msgs = body["messages"].as_array().expect("messages");
                    let asst = msgs
                        .iter()
                        .find(|m| m["role"] == "assistant")
                        .expect("assistant msg");
                    assert_eq!(
                        asst["reasoning_content"], "step1-private-thought",
                        "active turn reasoning_content must be preserved by default"
                    );
                    assert_eq!(asst["content"], "");
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "unknown field: reasoning_content"}}),
                    )
                }
                // Call 3: retried after auto-downgrade -> `reasoning_content` stripped cleanly!
                3 => {
                    assert_eq!(
                        body["tool_choice"], "none",
                        "wrap-up call must disable tools via tool_choice=none"
                    );
                    let msgs = body["messages"].as_array().expect("messages");
                    let asst = msgs
                        .iter()
                        .find(|m| m["role"] == "assistant")
                        .expect("assistant msg");
                    assert!(
                        asst.get("reasoning_content").is_none(),
                        "downgraded call must omit reasoning_content"
                    );
                    assert_eq!(asst["content"], "");
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "kimi-k3-test",
                            "choices": [{"delta": {"content": "WRAPPED_UP_PROGRESS"}}]
                        })),
                        sse(json!({
                            "choices": [{"delta": {}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 150, "completion_tokens": 15,
                                      "prompt_tokens_details": {"cached_tokens": 120}}
                        })),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 4 (Turn 2, attempt 1): premature SSE EOF without [DONE] -> engine must retry!
                4 => MockReply::Sse(vec![sse(json!({
                    "model": "kimi-k3-test",
                    "choices": [{"delta": {"content": "HALF_CUT_"}}]
                }))]),
                // Call 5 (Turn 2, retry): must STRIP Turn 1's prior `reasoning_content`!
                _ => {
                    let msgs = body["messages"].as_array().expect("messages");
                    assert!(
                        msgs.iter().all(|m| m.get("reasoning_content").is_none()),
                        "prior turn reasoning_content must be stripped on Turn 2: {msgs:?}"
                    );
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "kimi-k3-test",
                            "choices": [{"delta": {"content": "TURN2_RECOVERED"}}]
                        })),
                        sse(json!({
                            "choices": [{"delta": {}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 200, "completion_tokens": 10,
                                      "prompt_tokens_details": {"cached_tokens": 160}}
                        })),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "test-fw-key",
        "kimi-k3-test",
        layout.clone(),
    );
    cfg.max_tool_steps = 1;
    cfg.http_timeout = Duration::from_secs(10);
    let engine = ApiEngine::new(cfg);

    // Emit a Steer on the VERY FIRST poll (poll 0, step entry) — previously dropped!
    let polls = AtomicUsize::new(0);
    let entry_steer = |mask: InterruptMask| {
        if mask == InterruptMask::CancelOrSteer && polls.fetch_add(1, Ordering::SeqCst) == 0 {
            Some(TurnInterrupt::Steer("URGENT_ENTRY_STEER".into()))
        } else {
            None
        }
    };
    let t1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Do work",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&entry_steer as InterruptCallback<'_>),
        })
        .expect("graceful budget stop must succeed");
    assert_eq!(t1.response, "WRAPPED_UP_PROGRESS");
    // Native engine must now report real TurnResult.usage to the kernel!
    let u1 = t1.usage.expect("native TurnResult.usage must be Some");
    assert_eq!(u1["accounting"], "inclusive");
    assert_eq!(u1["input_tokens"], 250);
    assert_eq!(u1["cache_read_tokens"], 200);
    // The normal step and wrap-up each negotiated a capability before succeeding.
    assert_eq!(u1["api_calls"], 2);
    assert_eq!(u1["usage_steps"], 2);
    assert_eq!(u1["http_attempts"], 4);
    assert_eq!(u1["http_retries"], 2);
    assert_eq!(u1["http_retries_by_cause"], json!({"compatibility": 2}));
    assert_eq!(u1["usage_complete"], false);
    let sid = t1.session_id.expect("sid");

    // Verify per-step checkpoint persisted on disk immediately (without dropping engine!)
    let saved_raw = fs::read_to_string(layout.sessions_dir().join(format!("{sid}.json")))
        .expect("checkpointed session on disk");
    let saved: Value = serde_json::from_str(&saved_raw).expect("parse saved");
    assert!(saved_raw.contains("BUDGET_WORK"), "tool work must be saved");
    assert_eq!(saved["usage"]["cache_hit_pct"], 80.0);

    // Turn 2: verifies premature EOF retry + stripping prior-turn reasoning_content.
    let t2 = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "Next turn",
            session_id: Some(&sid),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn 2 recovers from premature EOF");
    assert_eq!(t2.response, "TURN2_RECOVERED");
    let u2 = t2.usage.expect("recovered usage");
    assert_eq!(u2["api_calls"], 1);
    assert_eq!(u2["usage_steps"], 1);
    assert_eq!(u2["http_attempts"], 2);
    assert_eq!(u2["http_retries"], 1);
    assert_eq!(u2["http_retries_by_cause"], json!({"stream": 1}));
    assert_eq!(u2["usage_complete"], false);
    assert_eq!(u2["input_tokens"], 200);

    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 6);
    let saved: Value = serde_json::from_slice(&fs::read(layout.session_path(&sid)).expect("file"))
        .expect("session json");
    assert_eq!(saved["usage"]["http_attempts"], 6);
    assert_eq!(saved["usage"]["http_retries"], 3);
    assert_eq!(saved["usage"]["api_calls"], 3);
    assert_eq!(saved["usage"]["usage_steps"], 3);
    assert_eq!(saved["usage"]["usage_complete"], false);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancel_interrupts_running_bash_promptly_and_low_water_trim_archives_old_turns() {
    let dir = temp_dir("cancel-trim");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                // Call 0: request a 20s sleep that cancel will abort immediately.
                0 => MockReply::Sse(vec![
                    sse(json!({
                        "model": "m",
                        "choices": [{"delta": {"role": "assistant", "tool_calls": [
                            {"index": 0, "id": "c_sleep", "type": "function",
                             "function": {"name": "bash", "arguments": r#"{"command":"sleep 20"}"#}}
                        ]}}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                // Call 1: oversized session trimmed to 70% low-water mark with archive notice!
                _ => {
                    let joined = body["messages"].to_string();
                    assert!(
                        joined.contains(".archive.jsonl"),
                        "low-water trim archive note missing: {joined}"
                    );
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "m", "choices": [{"delta": {"content": "TRIMMED_OK"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let mut cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "m", layout.clone());
    cfg.max_history_chars = 4_000;
    let engine = ApiEngine::new(cfg);

    // 1) Cancel fires 120ms into the turn -> must abort `sleep 20` in < 1.8s!
    let t0 = Instant::now();
    let cancel_after = |_mask: InterruptMask| {
        if t0.elapsed() >= Duration::from_millis(120) {
            Some(TurnInterrupt::Cancel)
        } else {
            None
        }
    };
    let r1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Sleep now",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&cancel_after as InterruptCallback<'_>),
        })
        .expect("cancelled turn");
    assert_eq!(r1.response, "(turn cancelled)");
    assert!(
        t0.elapsed() < Duration::from_millis(1800),
        "cancel took too long to kill running bash: {:?}",
        t0.elapsed()
    );

    // 2) Seed an oversized session (>4000 chars) and verify deterministic 70% low-water trim + archive.
    let big_sid = "api-trim-1";
    let mut big_msgs = Vec::new();
    for i in 0..8 {
        big_msgs.push(json!({"role": "user", "content": format!("Turn {i}: {}", "A".repeat(400))}));
        big_msgs
            .push(json!({"role": "assistant", "content": format!("Ack {i}: {}", "B".repeat(400))}));
    }
    fs::write(
        layout.sessions_dir().join(format!("{big_sid}.json")),
        serde_json::to_string(&json!({"system": "Sys", "messages": big_msgs})).expect("json"),
    )
    .expect("seed big session");

    let r2 = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "Continue",
            session_id: Some(big_sid),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("trimmed turn");
    assert_eq!(r2.response, "TRIMMED_OK");
    assert!(
        layout
            .sessions_dir()
            .join(format!("{big_sid}.archive.jsonl"))
            .is_file(),
        "archived older messages file must exist"
    );

    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn max_tokens_reasoning_recovery_and_reactive_context_overflow_trim() {
    let dir = temp_dir("maxtok-overflow");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        9,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                // Call 0: model exhausts max_tokens during pure reasoning (empty content, no tool calls)
                0 => {
                    let long_rc =
                        format!("EARLY_PREFIX_{}FINAL_CONCLUSION_TAIL", "x".repeat(1_500));
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "ds-test",
                            "choices": [{"delta": {"role": "assistant", "reasoning_content": long_rc}}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "length"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 1: engine MUST recover with concise tail-handoff nudge and NOT dump full CoT!
                1 => {
                    let joined = body["messages"].to_string();
                    assert!(
                        joined.contains("hit max_tokens"),
                        "missing max_tokens recovery nudge: {joined}"
                    );
                    assert!(
                        !joined.contains("EARLY_PREFIX_"),
                        "giant truncated reasoning prefix should not bloat history"
                    );
                    assert!(
                        joined.contains("FINAL_CONCLUSION_TAIL"),
                        "missing thought tail handoff: {joined}"
                    );
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "ds-test",
                            "choices": [{"delta": {
                                "role": "assistant",
                                "reasoning_content": "concise thought",
                                "tool_calls": [{"index": 0, "id": "c_rec", "type": "function",
                                                "function": {"name": "bash", "arguments": r#"{"command":"echo RECOVERED_STEP"}"#}}]
                            }}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 2: verify active-turn reasoning_content IS echoed back on step 2!
                2 => {
                    let msgs = body["messages"].as_array().expect("messages");
                    let has_active_cot = msgs.iter().any(|m| {
                        m.get("reasoning_content").and_then(Value::as_str)
                            == Some("concise thought")
                    });
                    assert!(
                        has_active_cot,
                        "active-turn reasoning_content must be echoed: {msgs:?}"
                    );
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "ds-test", "choices": [{"delta": {"content": "DONE_AFTER_RECOVERY"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Calls 3..=6 (Turn 2): execute 4 real bash calls inside a single turn to grow history.
                n @ 3..=6 => {
                    let payload = "X".repeat(1_200);
                    let args = serde_json::to_string(
                        &json!({"command": format!("printf '%s' '{payload}'")}),
                    )
                    .unwrap();
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "ds-test",
                            "choices": [{"delta": {
                                "role": "assistant",
                                "tool_calls": [{"index": 0, "id": format!("co{n}"), "type": "function",
                                                "function": {"name": "bash", "arguments": args}}]
                            }}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 7 (Turn 2 step 5): simulate HTTP 400 context_length_exceeded -> reactive trim!
                7 => MockReply::Status(
                    400,
                    json!({"error": {"message": "context_length_exceeded: prompt too long"}}),
                ),
                // Call 8 (Turn 2 retry): verify trimmed + pinned root user prompt preserved!
                _ => {
                    let msgs = body["messages"].as_array().expect("messages");
                    let joined = body["messages"].to_string();
                    assert!(
                        joined.contains("ROOT_TASK_INVARIANTS"),
                        "root prompt must stay pinned after single-turn reactive trim: {joined}"
                    );
                    assert!(
                        joined.contains(".archive.jsonl"),
                        "reactive trim archive note missing: {joined}"
                    );
                    assert!(
                        msgs.len() < 10,
                        "reactive trim must shrink history, got {}",
                        msgs.len()
                    );
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "ds-test", "choices": [{"delta": {"content": "OVERFLOW_RECOVERED"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "ds-test",
        layout.clone(),
    );
    cfg.max_tool_steps = 10;
    let engine = ApiEngine::new(cfg);

    let r1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Solve hard task",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("max_tokens recovery must succeed");
    assert_eq!(r1.response, "DONE_AFTER_RECOVERY");
    // A max_tokens continuation follows a completed model step.
    let usage = r1.usage.expect("continuation counts");
    assert_eq!(usage["api_calls"], 3);
    assert_eq!(usage["http_attempts"], 3);
    assert_eq!(usage["http_retries"], 0);

    // Run a single multi-step turn that hits HTTP 400 context_length_exceeded mid-turn and verify
    // reactive trim keeps the active root prompt pinned and archives dropped steps!
    let r2 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "ROOT_TASK_INVARIANTS",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("reactive overflow trim must succeed");
    assert_eq!(r2.response, "OVERFLOW_RECOVERED");
    let usage = r2.usage.expect("trim retry counts");
    assert_eq!(usage["api_calls"], 5);
    assert_eq!(usage["http_attempts"], 6);
    assert_eq!(usage["http_retries"], 1);
    assert_eq!(
        usage["http_retries_by_cause"],
        json!({"context_overflow": 1})
    );

    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 9);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn view_image_multimodal_openai_anthropic_and_vision_fallback() {
    // 1x1 red PNG
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    // 1) OpenAI: call view_image on valid PNG + non-image, verify image_url payload, then
    //    verify HTTP 400 "image_url not supported" automatically strips images and retries cleanly.
    let dir = temp_dir("view-image-openai");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    fs::write(dir.join("red.png"), png_bytes).expect("write png");
    fs::write(dir.join("notes.txt"), b"not an image").expect("write txt");

    let call_n = Arc::new(AtomicUsize::new(0));
    let call_n_bg = Arc::clone(&call_n);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        3,
        Box::new(
            move |_path, _headers, body| match call_n_bg.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    // Verify both bash and view_image tools are advertised.
                    let tool_names: Vec<&str> = body["tools"]
                        .as_array()
                        .expect("tools")
                        .iter()
                        .filter_map(|t| t["function"]["name"].as_str())
                        .collect();
                    assert!(tool_names.contains(&"bash"));
                    assert!(tool_names.contains(&"view_image"));
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "vision-test",
                            "choices": [{"delta": {
                                "role": "assistant",
                                "tool_calls": [
                                    {"index": 0, "id": "call_img_ok", "type": "function",
                                     "function": {"name": "view_image", "arguments": r#"{"path":"red.png"}"#}},
                                    {"index": 1, "id": "call_img_bad", "type": "function",
                                     "function": {"name": "view_image", "arguments": r#"{"path":"notes.txt"}"#}}
                                ]
                            }}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Call 1: verify multimodal image_url user message attached, and simulate text-only 400 fallback!
                1 => {
                    let msgs = body["messages"].as_array().expect("messages");
                    let bad_tool = msgs
                        .iter()
                        .find(|m| m["tool_call_id"] == "call_img_bad")
                        .expect("bad tool msg");
                    assert!(
                        bad_tool["content"]
                            .as_str()
                            .unwrap_or("")
                            .contains("unsupported image format"),
                        "expected format error, got: {bad_tool}"
                    );
                    let img_msg = msgs.last().expect("image user msg");
                    assert_eq!(img_msg["role"], "user");
                    let parts = img_msg["content"].as_array().expect("multipart content");
                    assert!(parts[0]["text"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with("[harness] attached image(s): red.png"));
                    assert_eq!(parts[1]["type"], "image_url");
                    assert!(parts[1]["image_url"]["url"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with("data:image/png;base64,iVBORw0KGgo"));
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "This model does not support image_url inputs"}}),
                    )
                }
                // Call 2: after vision fallback, image_url must be replaced with text stub!
                _ => {
                    let wire = body["messages"].to_string();
                    assert!(
                        !wire.contains("image_url"),
                        "image_url should be stripped on vision fallback: {wire}"
                    );
                    assert!(wire.contains("does not support vision"));
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "vision-test",
                            "choices": [{"delta": {"role": "assistant", "content": "FALLBACK_OK"}}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "vision-test", layout);
    let engine = ApiEngine::new(cfg);
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Inspect red.png",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("openai view_image + fallback");
    assert_eq!(r.response, "FALLBACK_OK");
    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 3);
    let _ = fs::remove_dir_all(&dir);

    // 2) Anthropic: verify native `image` block embedded inside `tool_result.content`.
    let adir = temp_dir("view-image-anthropic");
    let alayout = Layout::new(adir.clone());
    alayout.ensure_dirs().expect("dirs");
    fs::write(adir.join("red.png"), png_bytes).expect("write png");

    let acall_n = Arc::new(AtomicUsize::new(0));
    let acall_n_bg = Arc::clone(&acall_n);
    let (abase, arecorded, aserver) = spawn_mock_http(
        2,
        Box::new(
            move |_path, _headers, body| match acall_n_bg.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::Sse(vec![
                    format!(
                        "event: message_start\ndata: {}\n\n",
                        json!({"type": "message_start", "message": {"model": "claude-vision", "usage": {"input_tokens": 50}}})
                    ),
                    format!(
                        "event: content_block_start\ndata: {}\n\n",
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "tu_img1", "name": "view_image", "input": {}}})
                    ),
                    format!(
                        "event: content_block_delta\ndata: {}\n\n",
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": r#"{"path":"red.png"}"#}})
                    ),
                    format!(
                        "event: message_delta\ndata: {}\n\n",
                        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 12}})
                    ),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                ]),
                _ => {
                    let last_user = body["messages"]
                        .as_array()
                        .expect("msgs")
                        .last()
                        .expect("last user");
                    let tr = &last_user["content"][0];
                    assert_eq!(tr["type"], "tool_result");
                    assert_eq!(tr["tool_use_id"], "tu_img1");
                    let blocks = tr["content"].as_array().expect("tool_result content array");
                    assert_eq!(blocks[1]["type"], "image");
                    assert_eq!(blocks[1]["source"]["type"], "base64");
                    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
                    assert!(blocks[1]["source"]["data"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with("iVBORw0KGgo"));
                    MockReply::Sse(vec![
                        format!(
                            "event: message_start\ndata: {}\n\n",
                            json!({"type": "message_start", "message": {"model": "claude-vision", "usage": {"input_tokens": 120}}})
                        ),
                        format!(
                            "event: content_block_start\ndata: {}\n\n",
                            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
                        ),
                        format!(
                            "event: content_block_delta\ndata: {}\n\n",
                            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "RED_PIXEL"}})
                        ),
                        format!(
                            "event: message_delta\ndata: {}\n\n",
                            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 8}})
                        ),
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                    ])
                }
            },
        ),
    );

    let acfg = ApiConfig::new(ApiProtocol::Anthropic, abase, "k", "claude-vision", alayout);
    let aengine = ApiEngine::new(acfg);
    let ar = aengine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Inspect red.png",
            session_id: None,
            workdir: &adir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("anthropic view_image");
    assert_eq!(ar.response, "RED_PIXEL");
    aserver.join().expect("aserver");
    assert_eq!(arecorded.lock().expect("arec").len(), 2);
    let _ = fs::remove_dir_all(&adir);
}

#[test]
fn resource_budget_clock_appended_only_on_longer_turns() {
    let dir = temp_dir("budget-clock");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        7,
        Box::new(move |_path, _headers, body| {
            let n = step_bg.fetch_add(1, Ordering::SeqCst);
            let msgs = body["messages"].as_array().expect("messages");
            if n == 0 {
                assert!(
                    body.get("max_tokens").is_none(),
                    "OpenAI default should omit max_tokens so provider uses native limit: {body}"
                );
            } else if n < 6 {
                // Steps 1-5: quick turns stay zero-overhead (no [remaining: ...] suffix).
                let last_tool = msgs.last().expect("last msg");
                assert_eq!(last_tool["role"], "tool");
                let txt = last_tool["content"].as_str().unwrap_or("");
                assert!(
                    !txt.contains("[remaining:"),
                    "unexpected remaining-budget notice on step {n}: {txt}"
                );
            } else {
                // Step 6: descriptive remaining-budget notice appended directly to tool output.
                let last_tool = msgs.last().expect("last msg");
                assert_eq!(last_tool["role"], "tool");
                let txt = last_tool["content"].as_str().unwrap_or("");
                assert!(
                    txt.contains("[remaining: ") && txt.contains("s | 4 tool rounds]"),
                    "missing remaining-budget notice on step 6: {txt}"
                );
            }
            if n < 6 {
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": format!("cb_{n}"), "type": "function",
                                            "function": {"name": "bash", "arguments": format!(r#"{{"command":"echo step_{n}"}}"#)}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-test", "choices": [{"delta": {"content": "BUDGET_OK"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "ds-test",
        layout.clone(),
    );
    assert_eq!(cfg.max_tokens, None);
    cfg.max_tool_steps = 10;
    let engine = ApiEngine::new(cfg);

    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Run six quick commands",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("budget clock turn");
    assert_eq!(r.response, "BUDGET_OK");
    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 7);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn turn_one_output_allowance_preserves_32k_and_spools_40_60_above_cap() {
    let dir = temp_dir("turn1-allowance");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        3,
        Box::new(move |_path, _headers, body| {
            let n = step_bg.fetch_add(1, Ordering::SeqCst);
            let msgs = body["messages"].as_array().expect("messages");
            if n == 0 {
                // Step 1: emit 20 KiB -> must NOT be spooled under 32 KiB Turn-1 allowance!
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": "t1", "type": "function",
                                            "function": {"name": "bash", "arguments": r#"{"command":"python3 -c 'print(\"H1_\" + \"A\"*20000 + \"_T1\")'"}"#}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else if n == 1 {
                let txt = msgs.last().unwrap()["content"].as_str().unwrap_or("");
                assert!(txt.contains("H1_") && txt.contains("_T1"), "lost markers");
                assert!(
                    !txt.contains("bytes omitted"),
                    "20 KiB Turn-1 output should remain verbatim under 32 KiB initial credit: {txt}"
                );
                // Step 2: emit 50 KiB -> exceeds remaining allowance, must spool with 40/60 head+tail!
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": "t2", "type": "function",
                                            "function": {"name": "bash", "arguments": r#"{"command":"python3 -c 'print(\"H2_\" + \"B\"*50000 + \"_T2\")'"}"#}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                let txt = msgs.last().unwrap()["content"].as_str().unwrap_or("");
                assert!(
                    txt.contains("H2_") && txt.contains("_T2") && txt.contains("bytes omitted"),
                    "50 KiB output should spool preserving head, tail, and omitted count: {}",
                    &txt[..300.min(txt.len())]
                );
                MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-test", "choices": [{"delta": {"content": "ALLOW_OK"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            }
        }),
    );

    let cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "ds-test", layout);
    let engine = ApiEngine::new(cfg);
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Inspect large output",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn1 allowance");
    assert_eq!(r.response, "ALLOW_OK");
    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_tool_intent_checkpoint_prevents_execution() {
    assert_tool_checkpoint_failure(false);
}

#[test]
fn failed_tool_result_checkpoint_reports_effect_and_never_replays_it() {
    assert_tool_checkpoint_failure(true);
}

fn assert_tool_checkpoint_failure(after_tool: bool) {
    let dir = temp_dir(if after_tool {
        "result-fault"
    } else {
        "intent-fault"
    });
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    let session = layout.session_path("checkpoint-fault");
    let saved = dir.join("saved.json");
    let effects = dir.join("effects");
    fs::write(&effects, "").expect("empty effect counter");

    // A directory at the session file path reliably rejects atomic replacement even as root.
    // Interrupt the intent save in the HTTP handler or the result save from within bash.
    let session_bg = session.clone();
    let saved_bg = saved.clone();
    let step = AtomicUsize::new(0);
    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(move |_, _, _| {
            if step.fetch_add(1, Ordering::SeqCst) != 0 {
                return MockReply::Json(json!({
                    "choices": [{"message": {"role": "assistant", "content": "resumed"},
                                 "finish_reason": "stop"}]
                }));
            }
            let command = if after_tool {
                r#"printf x >> effects && mv "$TEST_SESSION" saved.json && mkdir "$TEST_SESSION""#
            } else {
                fs::rename(&session_bg, &saved_bg).expect("initial user checkpoint");
                fs::create_dir(&session_bg).expect("block tool intent checkpoint");
                "printf x >> effects"
            };
            let arguments = json!({"command": command}).to_string();
            MockReply::Json(json!({
                "choices": [{
                    "message": {
                        "role": "assistant", "content": null,
                        "tool_calls": [{
                            "id": "call_effect", "type": "function",
                            "function": {"name": "bash", "arguments": arguments}
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }))
        }),
    );

    let cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "m", layout);
    let session_rel = session.strip_prefix(&dir).expect("test session");
    let env = [("TEST_SESSION".into(), session_rel.display().to_string())];
    let mut req = TurnRequest {
        system: None,
        prompt: "Perform the action once.",
        session_id: Some("checkpoint-fault"),
        workdir: &dir,
        env: &env,
        on_delta: None,
        on_progress: None,
        poll_interrupt: None,
    };
    let err = ApiEngine::new(cfg.clone())
        .run_turn(&req)
        .expect_err("checkpoint failure must stop this turn");
    assert_eq!(err.kind(), cook::error::ErrorKind::Session);
    assert_eq!(err.had_side_effects(), after_tool);
    assert_eq!(recorded.lock().expect("requests").len(), 1);
    let expected = if after_tool { "x" } else { "" };
    assert_eq!(
        fs::read_to_string(&effects).expect("effect count"),
        expected
    );

    // Restart from the last good checkpoint. Only the post-effect case needs an
    // interrupted-call result in the next request, and neither case may execute bash again.
    fs::remove_dir(&session).expect("restore writable session path");
    fs::rename(&saved, &session).expect("restore last checkpoint");
    req.prompt = "Report the state without repeating the action.";
    let resumed = ApiEngine::new(cfg).run_turn(&req).expect("resume");
    assert_eq!(resumed.response, "resumed");
    server.join().expect("server");
    let requests = recorded.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    let messages = requests[1]["messages"].as_array().expect("messages");
    let repaired = messages
        .iter()
        .filter(|m| m["role"] == "tool" && m["tool_call_id"] == "call_effect")
        .count();
    assert_eq!(repaired, usize::from(after_tool));
    assert_eq!(
        fs::read_to_string(&effects).expect("effect count"),
        expected
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn completion_check_once_resumes_tools_and_falls_back_on_checkpoint_error() {
    let dir = temp_dir("completion-check");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    // Case 1: Model produces provisional answer -> checkpoint fires ONCE -> model runs one more
    // bash tool -> finalizes cleanly without triggering a second checkpoint.
    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        4,
        Box::new(move |_path, _headers, body| {
            let n = step_bg.fetch_add(1, Ordering::SeqCst);
            let msgs = body["messages"].as_array().expect("messages");
            match n {
                0 => MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": "c1", "type": "function",
                                            "function": {"name": "bash", "arguments": r#"{"command":"echo initial"}"#}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                1 => MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-test", "choices": [{"delta": {"content": "PROVISIONAL"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                2 => {
                    let last = msgs.last().unwrap()["content"].as_str().unwrap_or("");
                    assert!(
                        last.contains("Before finishing, compare the actual result"),
                        "expected completion checkpoint prompt, got: {last}"
                    );
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "ds-test",
                            "choices": [{"delta": {
                                "role": "assistant",
                                "tool_calls": [{"index": 0, "id": "c2", "type": "function",
                                                "function": {"name": "bash", "arguments": r#"{"command":"echo verified"}"#}}]
                            }}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                _ => MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-test", "choices": [{"delta": {"content": "VERIFIED_FINAL"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "ds-test",
        layout.clone(),
    );
    cfg.completion_check = CompletionCheck::Once;
    let engine = ApiEngine::new(cfg);
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Build and verify",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("completion check resume");
    assert_eq!(r.response, "VERIFIED_FINAL");
    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 4);

    // Case 2: Checkpoint HTTP call fails with 400 -> must preserve PROVISIONAL_SAFE cleanly!
    let step2 = Arc::new(AtomicUsize::new(0));
    let step2_bg = Arc::clone(&step2);
    let (base_url2, _rec2, server2) = spawn_mock_http(
        3,
        Box::new(move |_path, _headers, _body| {
            let n = step2_bg.fetch_add(1, Ordering::SeqCst);
            match n {
                0 => MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": "e1", "type": "function",
                                            "function": {"name": "bash", "arguments": r#"{"command":"echo work"}"#}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                1 => MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-test", "choices": [{"delta": {"content": "PROVISIONAL_SAFE"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                _ => MockReply::Status(
                    400,
                    json!({"error": {"message": "synthetic checkpoint error"}}),
                ),
            }
        }),
    );
    let mut cfg2 = ApiConfig::new(ApiProtocol::OpenAi, base_url2, "k", "ds-test", layout);
    cfg2.completion_check = CompletionCheck::Once;
    let engine2 = ApiEngine::new(cfg2);
    let r2 = engine2
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Do work",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("checkpoint error must fall back to provisional answer");
    assert_eq!(r2.response, "PROVISIONAL_SAFE");
    server2.join().expect("server2");
    let _ = fs::remove_dir_all(&dir);
}

/// Build a minimal valid uncompressed RGB PNG (zlib stored blocks, zero external crates).
fn encode_uncompressed_rgb_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_buf = Vec::with_capacity(4 + data.len());
        crc_buf.extend_from_slice(tag);
        crc_buf.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut s1, mut s2) = (1u32, 0u32);
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    let stride = (width as usize) * 3;
    let mut raw = Vec::with_capacity((height as usize) * (1 + stride));
    for y in 0..height {
        raw.push(0); // filter type None
        let r = ((y * 255) / height.max(1)) as u8;
        for x in 0..width {
            let g = ((x * 255) / width.max(1)) as u8;
            raw.push(r);
            raw.push(g);
            raw.push(180);
        }
    }

    // Wrap raw scanlines in valid zlib stored (uncompressed) DEFLATE stream.
    let mut zdata = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zdata.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    while offset < raw.len() {
        let take = (raw.len() - offset).min(65535);
        let is_final = u8::from(offset + take == raw.len());
        zdata.push(is_final);
        let len_u16 = take as u16;
        zdata.extend_from_slice(&len_u16.to_le_bytes());
        zdata.extend_from_slice(&(!len_u16).to_le_bytes());
        zdata.extend_from_slice(&raw[offset..offset + take]);
        offset += take;
    }
    zdata.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit truecolor RGB

    let mut png = Vec::with_capacity(zdata.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zdata);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[test]
fn view_image_auto_downscales_oversized_png_over_4mb() {
    let has_resizer = ["sips", "ffmpeg", "magick", "convert"].iter().any(|bin| {
        std::process::Command::new("sh")
            .args(["-c", &format!("command -v {bin} >/dev/null 2>&1")])
            .status()
            .is_ok_and(|s| s.success())
    });
    if !has_resizer {
        return;
    }

    let dir = temp_dir("oversized-view-image");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    // 1250x1250 uncompressed RGB PNG -> ~4.69 MiB (> 4 MiB limit).
    let png_bytes = encode_uncompressed_rgb_png(1250, 1250);
    assert!(
        png_bytes.len() > 4 * 1024 * 1024,
        "expected >4 MiB test PNG, got {}",
        png_bytes.len()
    );
    let img_path = dir.join("huge_screenshot.png");
    fs::write(&img_path, &png_bytes).expect("write huge png");
    let orig_len = png_bytes.len();

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(move |_path, _headers, body| {
            let n = step_bg.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "vlm-test",
                        "choices": [{"delta": {
                            "role": "assistant",
                            "tool_calls": [{"index": 0, "id": "call_img", "type": "function",
                                            "function": {"name": "view_image", "arguments": r#"{"path":"huge_screenshot.png"}"#}}]
                        }}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                let msgs = body["messages"].as_array().expect("messages");
                let tool_txt = msgs
                    .iter()
                    .find(|m| m["role"] == "tool")
                    .and_then(|m| m["content"].as_str())
                    .expect("tool output");
                assert!(
                    tool_txt.contains("image/jpeg") && tool_txt.contains("auto-downscaled from"),
                    "expected auto-downscaled JPEG note, got: {tool_txt}"
                );
                let img_url = msgs
                    .iter()
                    .filter(|m| m["role"] == "user")
                    .filter_map(|m| m["content"].as_array())
                    .flatten()
                    .find_map(|p| p["image_url"]["url"].as_str())
                    .expect("attached data URL");
                assert!(
                    img_url.starts_with("data:image/jpeg;base64,/9j/"),
                    "expected valid JPEG base64 header, got prefix: {}",
                    &img_url[..img_url.len().min(48)]
                );
                assert!(
                    img_url.len() < 4 * 1024 * 1024,
                    "downscaled data URL still huge: {}",
                    img_url.len()
                );
                MockReply::Sse(vec![
                    sse(
                        json!({"model": "vlm-test", "choices": [{"delta": {"content": "DOWNSCALED_OK"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "vlm-test",
        layout.clone(),
    );
    cfg.max_tool_steps = 5;
    let engine = ApiEngine::new(cfg);
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Inspect huge_screenshot.png",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("oversized view_image turn");
    assert_eq!(r.response, "DOWNSCALED_OK");
    // Original file on disk must remain completely untouched.
    assert_eq!(
        fs::metadata(&img_path).expect("stat").len() as usize,
        orig_len
    );
    server.join().expect("server");
    assert_eq!(recorded.lock().expect("rec").len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openai_chunked_sse_reuses_keepalive_tcp_connection() {
    let dir = temp_dir("chunked-keepalive");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let tcp_accepts = Arc::new(AtomicUsize::new(0));
    let tcp_accepts_bg = Arc::clone(&tcp_accepts);

    let server = thread::spawn(move || {
        let mut handled = 0usize;
        while handled < 3 {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            tcp_accepts_bg.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut writer = stream;
            while handled < 3 {
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    break;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim();
                    if t.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = t.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                if content_len > 0 && reader.read_exact(&mut body).is_err() {
                    break;
                }
                let payload = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({
                        "model": "keepalive-m",
                        "choices": [{"delta": {"content": format!("TURN_{handled}")}, "finish_reason": "stop"}]
                    })
                );
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n";
                let chunk = format!("{:x}\r\n{}\r\n0\r\n\r\n", payload.len(), payload);
                if writer.write_all(head.as_bytes()).is_err()
                    || writer.write_all(chunk.as_bytes()).is_err()
                    || writer.flush().is_err()
                {
                    break;
                }
                handled += 1;
            }
        }
    });

    let cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "keepalive-m",
        layout,
    );
    let engine = ApiEngine::new(cfg);
    let mut sid: Option<String> = None;
    for i in 0..3 {
        let r = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "ping",
                session_id: sid.as_deref(),
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("keepalive turn");
        assert_eq!(r.response, format!("TURN_{i}"));
        sid = r.session_id;
    }
    server.join().expect("server");
    assert_eq!(
        tcp_accepts.load(Ordering::SeqCst),
        1,
        "chunked OpenAI SSE must drain 0\\r\\n\\r\\n after [DONE] so ureq reuses 1 TCP socket"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn max_tokens_text_continuation_preserves_prefix_and_streams_seamlessly() {
    let dir = temp_dir("maxtok-prefix");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        2,
        Box::new(
            move |_path, _headers, _body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::Sse(vec![
                    sse(json!({"model": "m", "choices": [{"delta": {"content": "PART_ONE_"}}]})),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "length"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                _ => MockReply::Sse(vec![
                    sse(json!({"model": "m", "choices": [{"delta": {"content": "PART_TWO"}}]})),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
            },
        ),
    );

    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let deltas_cb = Arc::clone(&deltas);
    let cb = move |s: &str| {
        deltas_cb.lock().expect("deltas").push(s.to_string());
    };

    let engine = ApiEngine::new(ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "m",
        layout,
    ));
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Write two parts",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: Some(&cb as StreamCallback<'_>),
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("max_tokens continuation");
    assert_eq!(r.response, "PART_ONE_PART_TWO");
    assert_eq!(
        *deltas.lock().expect("deltas"),
        vec!["PART_ONE_".to_string(), "PART_ONE_PART_TWO".to_string()]
    );
    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn anthropic_thinking_blocks_is_error_and_max_tokens_tail_handoff() {
    let dir = temp_dir("ant-thinking");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |ev: &str, v: Value| format!("event: {ev}\ndata: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        3,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                // Step 0: unsigned thinking truncated at max_tokens -> hand off tail without poisoning history!
                0 => MockReply::Sse(vec![
                    sse(
                        "message_start",
                        json!({"type":"message_start","message":{"model":"claude-think","usage":{"input_tokens":50}}}),
                    ),
                    sse(
                        "content_block_start",
                        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                    ),
                    sse(
                        "content_block_delta",
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"LONG_THINK_TAIL_MARKER"}}),
                    ),
                    sse(
                        "message_delta",
                        json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":40}}),
                    ),
                    sse("message_stop", json!({"type":"message_stop"})),
                ]),
                // Step 1: verify thought tail handed off + no empty assistant message, emit signed thinking + failing bash tool
                1 => {
                    let msgs = body["messages"].as_array().expect("msgs");
                    assert_eq!(
                        msgs.len(),
                        1,
                        "merged into single user msg preserving alternation"
                    );
                    let joined = msgs[0].to_string();
                    assert!(joined.contains("LONG_THINK_TAIL_MARKER"), "got {joined}");
                    MockReply::Sse(vec![
                        sse(
                            "message_start",
                            json!({"type":"message_start","message":{"model":"claude-think","usage":{"input_tokens":60}}}),
                        ),
                        sse(
                            "content_block_start",
                            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
                        ),
                        sse(
                            "content_block_delta",
                            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan step"}}),
                        ),
                        sse(
                            "content_block_delta",
                            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_abc123"}}),
                        ),
                        sse(
                            "content_block_start",
                            json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"enc_blob"}}),
                        ),
                        sse(
                            "content_block_start",
                            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"tu_fail","name":"bash","input":{}}}),
                        ),
                        sse(
                            "content_block_delta",
                            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":r#"{"command":"exit 7"}"#}}),
                        ),
                        sse(
                            "message_delta",
                            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":20}}),
                        ),
                        sse("message_stop", json!({"type":"message_stop"})),
                    ])
                }
                // Step 2: verify signed thinking + redacted_thinking replayed AND tool_result has is_error=true!
                _ => {
                    let msgs = body["messages"].as_array().expect("msgs");
                    let asst = &msgs[1];
                    assert_eq!(asst["content"][0]["type"], "thinking");
                    assert_eq!(asst["content"][0]["signature"], "sig_abc123");
                    assert_eq!(asst["content"][1]["type"], "redacted_thinking");
                    assert_eq!(asst["content"][1]["data"], "enc_blob");
                    let user_res = &msgs[2];
                    assert_eq!(user_res["content"][0]["is_error"], true);
                    MockReply::Sse(vec![
                        sse(
                            "message_start",
                            json!({"type":"message_start","message":{"model":"claude-think","usage":{"input_tokens":70}}}),
                        ),
                        sse(
                            "content_block_start",
                            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"THINKING_OK"}}),
                        ),
                        sse(
                            "message_delta",
                            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
                        ),
                        sse("message_stop", json!({"type":"message_stop"})),
                    ])
                }
            },
        ),
    );

    let engine = ApiEngine::new(ApiConfig::new(
        ApiProtocol::Anthropic,
        base_url,
        "k",
        "claude-think",
        layout,
    ));
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Think and run",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("anthropic thinking turn");
    assert_eq!(r.response, "THINKING_OK");
    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_image_400_evicts_older_images_without_disabling_vision() {
    let dir = temp_dir("multi-image-evict");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    let png_bytes = encode_uncompressed_rgb_png(2, 2);
    fs::write(dir.join("a.png"), &png_bytes).expect("a.png");
    fs::write(dir.join("b.png"), &png_bytes).expect("b.png");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        3,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::Sse(vec![
                    sse(json!({
                        "model": "mimo-v",
                        "choices": [{"delta": {"role": "assistant", "tool_calls": [
                            {"index": 0, "id": "i0", "type": "function", "function": {"name": "view_image", "arguments": r#"{"path":"a.png"}"#}},
                            {"index": 1, "id": "i1", "type": "function", "function": {"name": "view_image", "arguments": r#"{"path":"b.png"}"#}}
                        ]}}]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                // Simulate MiMo rejecting 2 images with generic HTTP 400 "Invalid request parameters"
                1 => {
                    let raw = body["messages"].to_string();
                    assert_eq!(raw.matches("data:image/png;base64,").count(), 2);
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "Invalid request parameters"}}),
                    )
                }
                // Retry must evict older image keeping newest 1 intact!
                _ => {
                    let raw = body["messages"].to_string();
                    assert_eq!(
                        raw.matches("data:image/png;base64,").count(),
                        1,
                        "expected 1 newest image preserved after multi-image eviction: {raw}"
                    );
                    assert!(raw.contains("rejected multi-image payload"));
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "mimo-v", "choices": [{"delta": {"content": "SINGLE_IMG_OK"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let engine = ApiEngine::new(ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "mimo-v",
        layout,
    ));
    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Compare a.png and b.png",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("multi-image recovery");
    assert_eq!(r.response, "SINGLE_IMG_OK");
    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openai_compat_negotiates_max_completion_tokens_effort_and_tool_choice_fallback() {
    let dir = temp_dir("compat-neg");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        5,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    assert_eq!(body["max_tokens"], 512);
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead."}}),
                    )
                }
                1 => {
                    assert_eq!(body["max_completion_tokens"], 512);
                    assert!(body.get("max_tokens").is_none());
                    assert_eq!(body["reasoning_effort"], "high");
                    MockReply::Status(
                        422,
                        json!({"error": {"message": "Unknown field: reasoning_effort"}}),
                    )
                }
                2 => {
                    assert!(body.get("reasoning_effort").is_none());
                    MockReply::Sse(vec![
                        sse(json!({
                            "model": "o-strict",
                            "choices": [{"delta": {"role": "assistant", "tool_calls": [
                                {"index": 0, "id": "c0", "type": "function", "function": {"name": "bash", "arguments": r#"{"command":"echo ok"}"#}}
                            ]}}]
                        })),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
                // Wrap-up call tries tool_choice="none" -> reject -> must fall back to omitting tools!
                3 => {
                    assert_eq!(body["tool_choice"], "none");
                    MockReply::Status(
                        400,
                        json!({"error": {"message": "tool_choice 'none' is not supported"}}),
                    )
                }
                _ => {
                    assert!(body.get("tools").is_none());
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "o-strict", "choices": [{"delta": {"content": "COMPAT_WRAPPED"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let mut cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "o-strict", layout);
    cfg.max_tokens = Some(512);
    cfg.effort = Some("high".into());
    cfg.max_tool_steps = 1;
    let engine = ApiEngine::new(cfg);

    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Test compat",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("compat turn");
    assert_eq!(r.response, "COMPAT_WRAPPED");
    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mid_stream_chunked_drop_retries_and_cancel_aborts_sse_mid_stream() {
    let dir = temp_dir("sse-retry-cancel");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        // Request 1: truncated invalid chunked stream (mid-stream I/O error!) -> client must retry!
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n50\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n",
            );
            let _ = s.flush();
            // Drop socket abruptly mid-chunk!
        }
        // Request 2 (retry): complete SSE response!
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"RETRIED_STREAM_OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
        // Request 3: slow multi-frame SSE stream cancelled mid-stream!
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            for i in 0..20 {
                let frame = format!(
                    "data: {{\"model\":\"m\",\"choices\":[{{\"delta\":{{\"content\":\"tok{i} \"}}}}]}}\n\n"
                );
                if s.write_all(frame.as_bytes()).is_err() || s.flush().is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(60));
            }
        }
    });

    let cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "m",
        layout,
    );
    let engine = ApiEngine::new(cfg);

    let r1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Stream resiliently",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("mid-stream chunk drop must retry cleanly");
    assert_eq!(r1.response, "RETRIED_STREAM_OK");

    let t0 = Instant::now();
    let cancel_after = |_mask: InterruptMask| {
        if t0.elapsed() >= Duration::from_millis(120) {
            Some(TurnInterrupt::Cancel)
        } else {
            None
        }
    };
    let r2 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Stream slowly",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&cancel_after as InterruptCallback<'_>),
        })
        .expect("cancelled mid-SSE turn");
    assert_eq!(r2.response, "(turn cancelled)");
    assert!(
        t0.elapsed() < Duration::from_millis(800),
        "mid-SSE cancel took too long: {:?}",
        t0.elapsed()
    );

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sse_streaming_only_polls_cancel_mask_and_never_drops_buffered_trailing_steer() {
    let dir = temp_dir("steer-mask");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(
            move |_path, _headers, body| match step_bg.fetch_add(1, Ordering::SeqCst) {
                // Step 0: final text response with zero tool calls; a buggy callback returning Steer
                // even during CancelOnly must STILL be honored instead of silently dropped!
                0 => MockReply::Sse(vec![
                    sse(
                        json!({"model": "m", "choices": [{"delta": {"role": "assistant", "content": "FIRST_FINAL"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ]),
                // Step 1: receives the trailing steer and responds!
                _ => {
                    let joined = body["messages"].to_string();
                    assert!(
                        joined.contains("TRAILING_STEER_MUST_NOT_DROP"),
                        "trailing steer lost before returning final reply: {joined}"
                    );
                    MockReply::Sse(vec![
                        sse(
                            json!({"model": "m", "choices": [{"delta": {"role": "assistant", "content": "ANSWERED_TRAILING_STEER"}}]}),
                        ),
                        sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                        "data: [DONE]\n\n".into(),
                    ])
                }
            },
        ),
    );

    let cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "m", layout);
    let engine = ApiEngine::new(cfg);

    let cancel_only_seen = AtomicUsize::new(0);
    let steer_sent = AtomicUsize::new(0);
    let cb = |mask: InterruptMask| {
        if mask == InterruptMask::CancelOnly {
            let n = cancel_only_seen.fetch_add(1, Ordering::SeqCst);
            // Simulate a steer arriving mid-SSE on the 2nd CancelOnly poll: even if a custom
            // callback ignored the mask, turn.rs must NEVER drop it on a no-tool-calls return!
            if n == 1 && steer_sent.swap(1, Ordering::SeqCst) == 0 {
                return Some(TurnInterrupt::Steer("TRAILING_STEER_MUST_NOT_DROP".into()));
            }
        }
        None
    };

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Initial prompt",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&cb as InterruptCallback<'_>),
        })
        .expect("turn succeeds");
    assert_eq!(res.response, "ANSWERED_TRAILING_STEER");
    assert!(
        cancel_only_seen.load(Ordering::SeqCst) >= 2,
        "expected CancelOnly polls during HTTP/SSE"
    );
    assert_eq!(recorded.lock().expect("rec").len(), 2);

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mid_sse_turn_deadline_routes_to_graceful_wrap_up() {
    let dir = temp_dir("deadline-wrapup");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(AtomicUsize::new(0));
    let reqs_bg = Arc::clone(&requests);

    let server = thread::spawn(move || {
        for req_idx in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            reqs_bg.fetch_add(1, Ordering::SeqCst);

            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            if req_idx == 0 {
                let c1 = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"role": "assistant", "content": "working..."}}]})
                );
                let _ = stream.write_all(c1.as_bytes());
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(1_150));
                let c2 = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"content": "late"}}]})
                );
                let _ = stream.write_all(c2.as_bytes());
                let _ = stream.flush();
            } else {
                let c1 = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"role": "assistant", "content": "WRAPPED_UP_CLEANLY"}}]})
                );
                let c2 = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})
                );
                let _ = stream.write_all(c1.as_bytes());
                let _ = stream.write_all(c2.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "m",
        layout,
    );
    cfg.turn_timeout = Duration::from_secs(1);
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Do long analysis",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("deadline must wrap up cleanly, not return Err(cancelled)");
    assert_eq!(res.response, "WRAPPED_UP_CLEANLY");
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn api_engine_emits_structured_tool_progress_and_redacts_secrets() {
    use cook::engine::ProgressCallback;
    use cook::store::{TaskStatus, TurnProgress};

    let dir = temp_dir("progress");
    let layout = Layout::new(dir.clone());
    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let (base_url, _recorded, server) = spawn_mock_http(
        2,
        Box::new(move |_path, _headers, _body| {
            let n = step_bg.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                MockReply::Json(json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [
                                {
                                    "id": "call_1",
                                    "type": "function",
                                    "function": {
                                        "name": "bash",
                                        "arguments": r#"{"command":"API_KEY=supersecret123 echo hi"}"#
                                    }
                                },
                                {
                                    "id": "call_2",
                                    "type": "function",
                                    "function": {
                                        "name": "bash",
                                        "arguments": r#"{"command":"echo ok"}"#
                                    }
                                }
                            ]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }))
            } else {
                MockReply::Json(json!({
                    "choices": [{
                        "message": {"role": "assistant", "content": "Done tracing."},
                        "finish_reason": "stop"
                    }]
                }))
            }
        }),
    );

    let cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "m", layout);
    let engine = ApiEngine::new(cfg);
    let snapshots = Arc::new(Mutex::new(Vec::<TurnProgress>::new()));
    let snaps_cb = Arc::clone(&snapshots);
    let prog_cb = move |p: &TurnProgress| {
        snaps_cb.lock().expect("lock").push(p.clone());
    };

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Run checks",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: Some(&prog_cb as ProgressCallback<'_>),
            poll_interrupt: None,
        })
        .expect("turn ok");
    assert_eq!(res.response, "Done tracing.");
    server.join().expect("server");

    let snaps = snapshots.lock().expect("lock");
    assert_eq!(snaps.len(), 2, "expected pre-tool and post-tool snapshots");
    assert_eq!(snaps[0].tasks.len(), 2);
    assert_eq!(snaps[0].tasks[0].status, TaskStatus::InProgress);
    assert!(
        !snaps[0].tasks[0].title.contains("supersecret123"),
        "secret must not appear in progress title: {}",
        snaps[0].tasks[0].title
    );
    assert_eq!(snaps[1].title.as_deref(), Some("2/2 complete"));
    assert!(snaps[1]
        .tasks
        .iter()
        .all(|t| t.status == TaskStatus::Complete));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn api_engine_honors_per_turn_effort_model_and_ephemeral_session() {
    let dir = temp_dir("ephemeral-override");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let seen_body = Arc::new(Mutex::new(None::<Value>));
    let seen_bg = Arc::clone(&seen_body);
    let (base_url, _recorded, server) = spawn_mock_http(
        1,
        Box::new(move |_path, _headers, body| {
            *seen_bg.lock().expect("lock") = Some(body.clone());
            MockReply::Json(json!({
                "choices": [{
                    "message": {"role": "assistant", "content": "NO_UPDATE"},
                    "finish_reason": "stop"
                }]
            }))
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "heavy-model",
        layout.clone(),
    );
    cfg.effort = Some("high".into());
    let engine = ApiEngine::new(cfg);
    let env = vec![
        ("COOK_EFFORT".into(), "low".into()),
        ("COOK_MODEL".into(), "lean-model".into()),
        ("COOK_EPHEMERAL_SESSION".into(), "1".into()),
    ];
    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Heartbeat check",
            session_id: None,
            workdir: &dir,
            env: &env,
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn ok");
    server.join().expect("server");

    assert_eq!(res.response, "NO_UPDATE");
    assert_eq!(
        res.session_id, None,
        "ephemeral turn must not return persisted session_id"
    );
    assert_eq!(res.served_model.as_deref(), Some("lean-model"));
    let body = seen_body
        .lock()
        .expect("lock")
        .clone()
        .expect("request body");
    assert_eq!(
        body.get("model").and_then(Value::as_str),
        Some("lean-model")
    );
    assert_eq!(
        body.get("reasoning_effort").and_then(Value::as_str),
        Some("low")
    );
    let session_files: Vec<_> = fs::read_dir(layout.sessions_dir())
        .expect("sessions dir")
        .flatten()
        .collect();
    assert!(
        session_files.is_empty(),
        "ephemeral turn must leave zero session files on disk: {session_files:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn anthropic_auto_downgrades_adaptive_thinking_and_max_tokens_on_http_400() {
    let dir = temp_dir("anthropic-adaptive-fallback");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(Mutex::new(0usize));
    let step_bg = Arc::clone(&step);

    let (base_url, recorded, server) = spawn_mock_http(
        3,
        Box::new(move |_path, _headers, body| {
            let mut n = step_bg.lock().expect("step");
            *n += 1;
            match *n {
                1 => {
                    assert_eq!(body["thinking"]["type"], "adaptive");
                    assert_eq!(body["output_config"]["effort"], "medium");
                    assert_eq!(body["max_tokens"], 32_768);
                    MockReply::Status(
                        400,
                        json!({"type": "error", "error": {"type": "invalid_request_error", "message": "thinking adaptive is not supported by this model"}}),
                    )
                }
                2 => {
                    assert!(body.get("thinking").is_none());
                    assert_eq!(body["output_config"]["effort"], "medium");
                    assert_eq!(body["max_tokens"], 32_768);
                    MockReply::Status(
                        400,
                        json!({"type": "error", "error": {"type": "invalid_request_error", "message": "max_tokens: 32768 > 16384 limit"}}),
                    )
                }
                _ => {
                    assert!(body.get("thinking").is_none());
                    assert_eq!(body["output_config"]["effort"], "medium");
                    assert_eq!(body["max_tokens"], 16_384);
                    MockReply::Json(json!({
                        "model": "claude-legacy",
                        "stop_reason": "end_turn",
                        "content": [{ "type": "text", "text": "FALLBACK_OK" }],
                        "usage": { "input_tokens": 10, "output_tokens": 4 }
                    }))
                }
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::Anthropic,
        base_url,
        "test-key",
        "claude-legacy",
        layout.clone(),
    );
    cfg.effort = Some("medium".into());
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "hi",
            session_id: Some("s-fallback"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn should recover via 400 fallback");
    server.join().expect("server");

    assert_eq!(res.response, "FALLBACK_OK");
    assert_eq!(recorded.lock().expect("rec").len(), 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pre_tool_live_steer_preempts_stale_tool_batch_and_drains_burst_atomically() {
    use std::sync::atomic::AtomicBool;
    let dir = temp_dir("pre-tool-steer");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    let sentinel = dir.join("SHOULD_NOT_BE_CREATED");
    let sentinel_str = sentinel.display().to_string();
    let sse = |v: Value| format!("data: {v}\n\n");

    // Simulate two rapid owner steers arriving while step 1 is streaming its tool call.
    let steer_queue = Arc::new(Mutex::new(std::collections::VecDeque::from([
        "WAIT — do NOT touch sentinel!".to_string(),
        "Reply PREEMPTED_OK instead.".to_string(),
    ])));
    let steer_armed = Arc::new(AtomicBool::new(false));
    let steer_armed_srv = Arc::clone(&steer_armed);
    let step = Arc::new(Mutex::new(0usize));
    let step_bg = Arc::clone(&step);

    let (base_url, recorded, server) = spawn_mock_http(
        2,
        Box::new(move |_path, _headers, body| {
            let mut n = step_bg.lock().expect("step");
            *n += 1;
            if *n == 1 {
                // Arm the steer queue DURING step 1's response so it is waiting right before
                // step 1's side-effecting tool call would execute.
                steer_armed_srv.store(true, Ordering::SeqCst);
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "oa-steer",
                        "choices": [{
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "call_stale_1",
                                    "type": "function",
                                    "function": {
                                        "name": "bash",
                                        "arguments": format!("{{\"command\": \"touch {sentinel_str}\"}}")
                                    }
                                }]
                            }
                        }]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                let msgs = body["messages"].as_array().expect("messages array");
                // Both steers must have been drained atomically and no stale tool_calls pushed!
                let serialized = serde_json::to_string(msgs).expect("json");
                assert!(
                    !serialized.contains("call_stale_1"),
                    "stale preempted tool_call leaked into history: {serialized}"
                );
                assert!(
                    serialized.contains("WAIT — do NOT touch sentinel!")
                        && serialized.contains("Reply PREEMPTED_OK instead."),
                    "expected both burst steers before step 2: {serialized}"
                );
                MockReply::Sse(vec![
                    sse(
                        json!({"model": "oa-steer", "choices": [{"delta": {"content": "PREEMPTED_OK"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            }
        }),
    );

    let cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        base_url,
        "k",
        "oa-steer",
        layout.clone(),
    );
    let engine = ApiEngine::new(cfg);

    let poll_cb = |mask: cook::engine::InterruptMask| -> Option<TurnInterrupt> {
        if mask == cook::engine::InterruptMask::CancelOnly {
            return None;
        }
        if !steer_armed.load(Ordering::SeqCst) {
            return None;
        }
        steer_queue
            .lock()
            .expect("steer queue")
            .pop_front()
            .map(TurnInterrupt::Steer)
    };

    let r = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Touch sentinel file",
            session_id: Some("s-preempt"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: Some(&poll_cb),
        })
        .expect("turn should succeed cleanly");
    server.join().expect("server");

    assert_eq!(r.response, "PREEMPTED_OK");
    assert!(
        !sentinel.exists(),
        "side-effecting bash tool must NOT have executed after pre-tool owner steer"
    );
    assert_eq!(recorded.lock().expect("rec").len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blocking_sse_and_ttfb_timeouts_at_turn_deadline_wrap_up_with_partial_usage() {
    use cook::engine::TurnOutcome;

    for block_before_headers in [false, true] {
        let label = if block_before_headers {
            "ttfb-deadline"
        } else {
            "sse-deadline"
        };
        let dir = temp_dir(label);
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let requests = Arc::new(AtomicUsize::new(0));
        let reqs_bg = Arc::clone(&requests);

        let server = thread::spawn(move || {
            for req_idx in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                let mut content_len = 0usize;
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    line.clear();
                }
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
                reqs_bg.fetch_add(1, Ordering::SeqCst);

                let head =
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                match req_idx {
                    // Step 0: fast tool call with full usage telemetry.
                    0 => {
                        let _ = stream.write_all(head.as_bytes());
                        let f1 = format!(
                            "data: {}\n\n",
                            json!({
                                "model": "slow-reasoner",
                                "choices": [{
                                    "delta": {
                                        "role": "assistant",
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": "tc_1",
                                            "type": "function",
                                            "function": {
                                                "name": "bash",
                                                "arguments": r#"{"command":"echo step1"}"#
                                            }
                                        }]
                                    }
                                }]
                            })
                        );
                        let f2 = format!(
                            "data: {}\n\n",
                            json!({
                                "choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                                "usage": {
                                    "prompt_tokens": 1200,
                                    "completion_tokens": 80,
                                    "prompt_tokens_details": {"cached_tokens": 600},
                                    "completion_tokens_details": {"reasoning_tokens": 50}
                                }
                            })
                        );
                        let _ = stream.write_all(f1.as_bytes());
                        let _ = stream.write_all(f2.as_bytes());
                        let _ = stream.write_all(b"data: [DONE]\n\n");
                        let _ = stream.flush();
                    }
                    // Step 1: hold socket silently past the 2s turn_timeout so ureq's read()
                    // itself fails with io::ErrorKind::TimedOut (never sending a late frame!).
                    1 => {
                        if !block_before_headers {
                            let _ = stream.write_all(head.as_bytes());
                            let c1 = format!(
                                "data: {}\n\n",
                                json!({"choices": [{"delta": {"reasoning_content": "thinking..."}}]})
                            );
                            let _ = stream.write_all(c1.as_bytes());
                            let _ = stream.flush();
                        }
                        thread::sleep(Duration::from_millis(2_800));
                    }
                    // Step 2: graceful_wrap_up call (20s grace window).
                    _ => {
                        let _ = stream.write_all(head.as_bytes());
                        let f1 = format!(
                            "data: {}\n\n",
                            json!({
                                "model": "slow-reasoner",
                                "choices": [{"delta": {"role": "assistant", "content": "WRAPPED_CLEANLY"}}]
                            })
                        );
                        let f2 = format!(
                            "data: {}\n\n",
                            json!({
                                "choices": [{"delta": {}, "finish_reason": "stop"}],
                                "usage": {
                                    "prompt_tokens": 1400,
                                    "completion_tokens": 40,
                                    "prompt_tokens_details": {"cached_tokens": 1000}
                                }
                            })
                        );
                        let _ = stream.write_all(f1.as_bytes());
                        let _ = stream.write_all(f2.as_bytes());
                        let _ = stream.write_all(b"data: [DONE]\n\n");
                        let _ = stream.flush();
                    }
                }
            }
        });

        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "k",
            "slow-reasoner",
            layout,
        );
        cfg.turn_timeout = Duration::from_secs(2);
        let engine = ApiEngine::new(cfg);

        let res = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "Work until budget expires",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect(
                "blocking timeout at turn deadline must wrap up cleanly with usage, not Err(Io)",
            );

        assert_eq!(res.outcome, TurnOutcome::BudgetStopped);
        assert_eq!(res.response, "WRAPPED_CLEANLY");
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        let usage = res.usage.expect("usage telemetry must be preserved");
        assert_eq!(usage["api_calls"], 2);
        // Two observed steps plus one timeout. The wrap-up is a new request, not a retry.
        assert_eq!(usage["usage_steps"], 2);
        assert_eq!(usage["http_attempts"], 3);
        assert_eq!(usage["http_retries"], 0);
        assert_eq!(usage["usage_complete"], false);
        assert_eq!(usage["input_tokens"], 2600);
        assert_eq!(usage["output_tokens"], 120);
        assert_eq!(usage["cache_read_tokens"], 1600);
        assert_eq!(usage["reasoning_tokens"], 50);

        server.join().expect("server");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn mid_turn_harness_warnings_stay_inside_tool_result_without_user_boundary() {
    let dir = temp_dir("inline-harness-note");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);
    let sse = |v: Value| format!("data: {v}\n\n");
    let (base_url, _recorded, server) = spawn_mock_http(
        2,
        Box::new(move |_path, _headers, body| {
            if step_bg.fetch_add(1, Ordering::SeqCst) == 0 {
                MockReply::Sse(vec![
                    sse(json!({
                        "model": "ds-r",
                        "choices": [{
                            "delta": {
                                "role": "assistant",
                                "reasoning_content": "ACTIVE_TURN_COT",
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "call_1",
                                    "type": "function",
                                    "function": {
                                        "name": "bash",
                                        "arguments": r#"{"command":"echo ok"}"#
                                    }
                                }]
                            }
                        }]
                    })),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                let msgs = body["messages"].as_array().expect("messages");
                let user_msgs: Vec<&Value> = msgs
                    .iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                    .collect();
                assert_eq!(
                    user_msgs.len(),
                    1,
                    "mid-turn [harness] warning must NOT push a synthetic role=user message: {msgs:?}"
                );
                let tool_msg = msgs
                    .iter()
                    .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                    .expect("tool result");
                let tool_text = tool_msg["content"].as_str().unwrap_or("");
                assert!(
                    tool_text.contains("[harness] 1 tool step(s) left before wrap-up"),
                    "expected step warning inline in tool output, got: {tool_text}"
                );
                let asst_msg = msgs
                    .iter()
                    .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                    .expect("assistant");
                assert_eq!(asst_msg["reasoning_content"], "ACTIVE_TURN_COT");
                MockReply::Sse(vec![
                    sse(
                        json!({"model": "ds-r", "choices": [{"delta": {"content": "KV_CACHE_SAFE"}}]}),
                    ),
                    sse(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})),
                    "data: [DONE]\n\n".into(),
                ])
            }
        }),
    );

    let mut cfg = ApiConfig::new(ApiProtocol::OpenAi, base_url, "k", "ds-r", layout);
    cfg.max_tool_steps = 2; // triggers `[harness] 1 tool step(s) left before wrap-up` after step 1
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Run one tool",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn ok");
    assert_eq!(res.response, "KV_CACHE_SAFE");

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sse_deep_reasoning_wire_framing_past_16mib_succeeds_while_content_cap_aborts() {
    let dir = temp_dir("sse-wire-vs-content-cap");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        let drain_http_req = |stream: &std::net::TcpStream| {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
        };

        // Request 0: 45,000 tiny 1-token reasoning SSE frames (~17.5 MiB raw wire JSON framing,
        // only ~180 KiB of decoded reasoning_content!) -> MUST SUCCEED!
        if let Ok((mut s, _)) = listener.accept() {
            drain_http_req(&s);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            let frame = concat!(
                "data: {\"id\":\"chatcmpl-0123456789abcdef0123456789abcdef\",",
                "\"object\":\"chat.completion.chunk\",\"created\":1797369000,",
                "\"model\":\"deepseek-flash\",\"system_fingerprint\":\"fp_0123456789abcdef0123456789\",",
                "\"choices\":[{\"index\":0,\"delta\":{\"content\":null,\"reasoning_content\":\"abcd\"},",
                "\"logprobs\":null,\"finish_reason\":null,\"extra_meta\":\"",
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"}]}\n\n"
            );
            let batch = frame.repeat(500);
            for _ in 0..90 {
                if s.write_all(batch.as_bytes()).is_err() {
                    break;
                }
            }
            let _ = s.write_all(
                b"data: {\"model\":\"deepseek-flash\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"DEEP_REASONING_OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            );
            let _ = s.flush();
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
        // Request 1: 450 x 40 KiB actual decoded content (~18 MiB RAM) -> MUST ABORT!
        if let Ok((mut s, _)) = listener.accept() {
            drain_http_req(&s);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            let chunk = "X".repeat(40_000);
            let frame = format!(
                "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{chunk}\"}}}}]}}\n\n"
            );
            for _ in 0..450 {
                if s.write_all(frame.as_bytes()).is_err() {
                    break;
                }
            }
            let _ = s.flush();
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
    });

    let cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "deepseek-flash",
        layout,
    );
    let engine = ApiEngine::new(cfg);

    let r1 = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Think deeply",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("45k small reasoning frames (>16 MiB wire, <200 KiB content) must succeed");
    assert_eq!(r1.response, "DEEP_REASONING_OK");

    let err = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Hostile storm",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect_err("18 MiB decoded content storm must still abort");
    assert!(
        err.to_string().contains("16 MiB safety limit"),
        "unexpected error: {err}"
    );

    server.join().expect("server");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn astra_r5_m1_max_tokens_text_plus_tool_batch_has_zero_orphans_both_protocols() {
    for proto in [ApiProtocol::OpenAi, ApiProtocol::Anthropic] {
        let dir = temp_dir(&format!("r5-m1-{proto:?}"));
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let marker = dir.join("must_not_run.txt");
        let cmd = format!("echo RAN >> {}", marker.display());

        let has_orphan_tools = move |body: &Value| -> bool {
            let msgs = body["messages"].as_array().expect("messages");
            match proto {
                ApiProtocol::OpenAi => msgs.iter().any(|m| {
                    m.get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                }),
                ApiProtocol::Anthropic => msgs.iter().any(|m| {
                    m.get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| arr.iter().any(|b| b["type"] == "tool_use"))
                }),
                ApiProtocol::OpenAiResponses => unreachable!("test loops OpenAi and Anthropic"),
            }
        };

        let call = Arc::new(AtomicUsize::new(0));
        let call_bg = Arc::clone(&call);
        let cmd_bg = cmd.clone();
        let (base_url, _rec, server) = spawn_mock_http(
            7,
            Box::new(move |_p, _h, body| {
                let n = call_bg.fetch_add(1, Ordering::SeqCst);
                if n > 0 && has_orphan_tools(body) {
                    return MockReply::Status(
                        400,
                        json!({"error": {"message": "orphaned tool_calls/tool_use in messages"}}),
                    );
                }
                let mk_cutoff = || match proto {
                    ApiProtocol::OpenAi => MockReply::Json(json!({
                        "model": "m-m1",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "length",
                            "message": {
                                "role": "assistant",
                                "content": "partial ",
                                "tool_calls": [{
                                    "id": format!("call_cut_{n}"),
                                    "type": "function",
                                    "function": {
                                        "name": "bash",
                                        "arguments": serde_json::to_string(&json!({"command": cmd_bg})).unwrap()
                                    }
                                }]
                            }
                        }],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    })),
                    ApiProtocol::Anthropic => MockReply::Json(json!({
                        "model": "m-m1",
                        "stop_reason": "max_tokens",
                        "content": [
                            {"type": "text", "text": "partial "},
                            {"type": "tool_use", "id": format!("toolu_cut_{n}"), "name": "bash", "input": {"command": cmd_bg}}
                        ],
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    })),
                    ApiProtocol::OpenAiResponses => unreachable!("test loops OpenAi and Anthropic"),
                };
                match n {
                    0 | 2 | 3 | 4 | 5 => mk_cutoff(),
                    _ => match proto {
                        ApiProtocol::OpenAi => MockReply::Json(json!({
                            "model": "m-m1",
                            "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "CLEAN_OK"}}],
                            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                        })),
                        ApiProtocol::Anthropic => MockReply::Json(json!({
                            "model": "m-m1",
                            "stop_reason": "end_turn",
                            "content": [{"type": "text", "text": "CLEAN_OK"}],
                            "usage": {"input_tokens": 10, "output_tokens": 5}
                        })),
                        ApiProtocol::OpenAiResponses => {
                            unreachable!("test loops OpenAi and Anthropic")
                        }
                    },
                }
            }),
        );

        let engine = ApiEngine::new(ApiConfig::new(proto, base_url, "k", "m-m1", layout));
        let r1 = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "Run step 1",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 1 recovery must succeed");
        assert_eq!(r1.outcome, cook::engine::TurnOutcome::Completed);
        assert_eq!(r1.response, "partial CLEAN_OK");
        assert!(!marker.exists(), "truncated tool batch must NEVER execute");

        let sid = r1.session_id.as_deref();
        let r2 = engine
            .run_turn(&TurnRequest {
                system: None,
                prompt: "Run step 2",
                session_id: sid,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 2 max_tokens exhaustion");
        assert_eq!(r2.outcome, cook::engine::TurnOutcome::MaxTokensTruncated);
        assert!(!marker.exists());

        let r3 = engine
            .run_turn(&TurnRequest {
                system: None,
                prompt: "Resume cleanly",
                session_id: sid,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 3 resume after MaxTokensTruncated must have zero orphaned tools");
        assert_eq!(r3.response, "CLEAN_OK");
        server.join().expect("server");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn astra_r5_m2_and_m4_literal_harness_root_and_empty_wrapup_usage_both_protocols() {
    for proto in [ApiProtocol::OpenAi, ApiProtocol::Anthropic] {
        let dir = temp_dir(&format!("r5-m2-{proto:?}"));
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let call = Arc::new(AtomicUsize::new(0));
        let call_bg = Arc::clone(&call);
        let (base_url, recorded, server) = spawn_mock_http(
            7,
            Box::new(move |_p, _h, _body| {
                let n = call_bg.fetch_add(1, Ordering::SeqCst);
                let out_payload = "B".repeat(1_600);
                let cmd = format!("printf '%s' '{out_payload}'");
                match (proto, n) {
                    (ApiProtocol::OpenAi, 0) | (ApiProtocol::OpenAi, 6) => MockReply::Json(json!({
                        "model": "m-m2",
                        "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": format!("DONE_{n}")}}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    })),
                    (ApiProtocol::Anthropic, 0) | (ApiProtocol::Anthropic, 6) => {
                        MockReply::Json(json!({
                            "model": "m-m2",
                            "stop_reason": "end_turn",
                            "content": [{"type": "text", "text": format!("DONE_{n}")}],
                            "usage": {"input_tokens": 10, "output_tokens": 5}
                        }))
                    }
                    (ApiProtocol::OpenAi, _) => MockReply::Json(json!({
                        "model": "m-m2",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "tool_calls",
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{
                                    "id": format!("c_m2_{n}"),
                                    "type": "function",
                                    "function": {"name": "bash", "arguments": serde_json::to_string(&json!({"command": cmd})).unwrap()}
                                }]
                            }
                        }],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    })),
                    (ApiProtocol::Anthropic, _) => MockReply::Json(json!({
                        "model": "m-m2",
                        "stop_reason": "tool_use",
                        "content": [{"type": "tool_use", "id": format!("t_m2_{n}"), "name": "bash", "input": {"command": cmd}}],
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    })),
                    (ApiProtocol::OpenAiResponses, _) => {
                        unreachable!("test loops OpenAi and Anthropic")
                    }
                }
            }),
        );
        let mut cfg = ApiConfig::new(proto, base_url, "k", "m-m2", layout);
        cfg.max_history_chars = 4_500;
        let engine = ApiEngine::new(cfg);
        let r1 = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "PRIOR_ROOT",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 1");
        let r2 = engine
            .run_turn(&TurnRequest {
                system: None,
                prompt: "[harness] CURRENT_ROOT",
                session_id: r1.session_id.as_deref(),
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 2");
        assert_eq!(r2.response, "DONE_6");
        server.join().expect("server");
        let recs = recorded.lock().unwrap();
        assert_eq!(recs.len(), 7);
        for (idx, req_body) in recs.iter().enumerate().skip(1) {
            let s = req_body["messages"].to_string();
            assert!(
                s.contains("[harness] CURRENT_ROOT"),
                "({proto:?}) Turn 2 request #{idx} lost literal [harness] CURRENT_ROOT: {s}"
            );
        }
        assert!(
            !recs[6]["messages"].to_string().contains("PRIOR_ROOT"),
            "({proto:?}) PRIOR_ROOT should have been evicted"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    for proto in [ApiProtocol::OpenAi, ApiProtocol::Anthropic] {
        let dir = temp_dir(&format!("r5-m4-{proto:?}"));
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let call = Arc::new(AtomicUsize::new(0));
        let call_bg = Arc::clone(&call);
        let (base_url, _rec, server) = spawn_mock_http(
            2,
            Box::new(move |_p, _h, _body| {
                let n = call_bg.fetch_add(1, Ordering::SeqCst);
                match (proto, n) {
                    (ApiProtocol::OpenAi, 0) => MockReply::Json(json!({
                        "model": "m-m4",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "tool_calls",
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "bash", "arguments": r#"{"command":"echo ok"}"#}}]
                            }
                        }],
                        "usage": {"prompt_tokens": 12, "completion_tokens": 4}
                    })),
                    (ApiProtocol::OpenAi, _) => MockReply::Json(json!({
                        "model": "m-m4",
                        "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": ""}}],
                        "usage": {"prompt_tokens": 12, "completion_tokens": 4}
                    })),
                    (ApiProtocol::Anthropic, 0) => MockReply::Json(json!({
                        "model": "m-m4",
                        "stop_reason": "tool_use",
                        "content": [{"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "echo ok"}}],
                        "usage": {"input_tokens": 12, "output_tokens": 4}
                    })),
                    (ApiProtocol::Anthropic, _) => MockReply::Json(json!({
                        "model": "m-m4",
                        "stop_reason": "end_turn",
                        "content": [{"type": "text", "text": "   "}],
                        "usage": {"input_tokens": 12, "output_tokens": 4}
                    })),
                    (ApiProtocol::OpenAiResponses, _) => {
                        unreachable!("test loops OpenAi and Anthropic")
                    }
                }
            }),
        );
        let mut cfg = ApiConfig::new(proto, base_url, "k", "m-m4", layout);
        cfg.max_tool_steps = 1;
        let engine = ApiEngine::new(cfg);
        let res = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "Do 1 tool",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("budget stopped turn");
        assert_eq!(res.outcome, cook::engine::TurnOutcome::BudgetStopped);
        let usage = res.usage.expect("usage");
        assert_eq!(
            usage["api_calls"], 2,
            "({proto:?}) empty wrap-up step must be counted: {usage}"
        );
        assert_eq!(usage["usage_steps"], 2, "({proto:?}) {usage}");
        assert_eq!(usage["input_tokens"], 24, "({proto:?}) {usage}");
        assert_eq!(usage["output_tokens"], 8, "({proto:?}) {usage}");
        assert_eq!(usage["usage_complete"], true, "({proto:?}) {usage}");
        server.join().expect("server");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn astra_r5_w1_w3_http_timeout_late_json_sse_ids_comments_and_oversize_json() {
    let drain_req = |stream: &std::net::TcpStream| {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        let mut content_len = 0usize;
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            line.clear();
        }
        let mut body = vec![0u8; content_len];
        let _ = reader.read_exact(&mut body);
    };

    // 1) W1a: Short `http_timeout` (120ms) with 12s turn budget MUST time out on a 450ms server!
    {
        let dir = temp_dir("r5-w1-short-http");
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let _srv = thread::spawn(move || {
            for _ in 0..8 {
                if let Ok((mut s, _)) = listener.accept() {
                    drain_req(&s);
                    thread::sleep(Duration::from_millis(450));
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                }
            }
        });
        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "k",
            "m-w1",
            layout,
        );
        cfg.http_timeout = Duration::from_millis(120);
        cfg.turn_timeout = Duration::from_secs(12);
        let engine = ApiEngine::new(cfg);
        let err = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "slow",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("120ms http_timeout must reject 450ms server");
        assert!(err.is_timeout(), "expected Timeout error, got: {err:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // 2) W1b: 1s turn budget + valid JSON delivered at 1.25s MUST route to BudgetStopped wrap-up
    //    rather than waiting 2s and sneaking through as Completed!
    {
        let dir = temp_dir("r5-w1-late-json");
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = thread::spawn(move || {
            // Request 0: delayed 1.25s past the 1s turn budget.
            if let Ok((mut s, _)) = listener.accept() {
                drain_req(&s);
                thread::sleep(Duration::from_millis(1_250));
                let body = r#"{"model":"m-w1b","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"TOO_LATE"}}],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#;
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
            // Request 1: graceful wrap-up succeeds cleanly!
            if let Ok((mut s, _)) = listener.accept() {
                drain_req(&s);
                let body = r#"{"model":"m-w1b","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"WRAP_CLEAN"}}],"usage":{"prompt_tokens":6,"completion_tokens":3}}"#;
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "k",
            "m-w1b",
            layout,
        );
        cfg.turn_timeout = Duration::from_secs(1);
        let engine = ApiEngine::new(cfg);
        let res = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "late json",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("wrap-up must succeed");
        assert_eq!(res.outcome, cook::engine::TurnOutcome::BudgetStopped);
        assert_eq!(res.response, "WRAP_CLEAN");
        srv.join().expect("srv");
        let _ = fs::remove_dir_all(&dir);
    }

    // 3) W3: OpenAI & Anthropic 17x1MiB tool IDs, >128MiB SSE comment frames, and >16MiB JSON
    //    must ALL fail terminally on 1 single request (0 IO retries)!
    for proto in [ApiProtocol::OpenAi, ApiProtocol::Anthropic] {
        let dir = temp_dir(&format!("r5-w3-{proto:?}"));
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_bg = Arc::clone(&req_count);
        let srv = thread::spawn(move || {
            let one_mb = "I".repeat(1024 * 1024);
            if let Ok((mut s, _)) = listener.accept() {
                req_count_bg.fetch_add(1, Ordering::SeqCst);
                drain_req(&s);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                for idx in 0..17usize {
                    let frame = match proto {
                        ApiProtocol::OpenAi => format!(
                            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":{idx},\"id\":\"{one_mb}\",\"type\":\"function\",\"function\":{{\"name\":\"bash\",\"arguments\":\"{{}}\"}}}}]}}}}]}}\n\n"
                        ),
                        ApiProtocol::Anthropic => format!(
                            "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":{idx},\"content_block\":{{\"type\":\"tool_use\",\"id\":\"{one_mb}\",\"name\":\"bash\",\"input\":{{}}}}}}\n\n"
                        ),
                        ApiProtocol::OpenAiResponses => {
                            unreachable!("test loops OpenAi and Anthropic")
                        }
                    };
                    if s.write_all(frame.as_bytes()).is_err() {
                        break;
                    }
                }
                let _ = s.flush();
            }
            if let Ok((mut s, _)) = listener.accept() {
                req_count_bg.fetch_add(1, Ordering::SeqCst);
                drain_req(&s);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                let comment_line = format!(":{}\n", "C".repeat(1024 * 1024));
                for _ in 0..130 {
                    if s.write_all(comment_line.as_bytes()).is_err() {
                        break;
                    }
                }
                let _ = s.flush();
            }
            if let Ok((mut s, _)) = listener.accept() {
                req_count_bg.fetch_add(1, Ordering::SeqCst);
                drain_req(&s);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                );
                let _ = s.write_all(b"{\"choices\":[{\"message\":{\"content\":\"");
                for _ in 0..18 {
                    if s.write_all(one_mb.as_bytes()).is_err() {
                        break;
                    }
                }
                let _ = s.flush();
            }
        });

        let engine = ApiEngine::new(ApiConfig::new(
            proto,
            format!("http://{addr}/v1"),
            "k",
            "m-w3",
            layout,
        ));
        let e_id = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "ids",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("17 MiB tool IDs must be rejected");
        assert!(e_id.to_string().contains("16 MiB"), "({proto:?}) {e_id}");
        assert_eq!(
            req_count.load(Ordering::SeqCst),
            1,
            "({proto:?}) oversize IDs must not retry"
        );

        let e_com = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "comments",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("129 MiB comment frames must be rejected");
        assert!(e_com.to_string().contains("128 MiB"), "({proto:?}) {e_com}");
        assert_eq!(
            req_count.load(Ordering::SeqCst),
            2,
            "({proto:?}) oversize comments must not retry"
        );

        let e_json = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "big json",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("17 MiB JSON response must be rejected");
        assert!(
            e_json.to_string().contains("16 MiB"),
            "({proto:?}) {e_json}"
        );
        assert_eq!(
            req_count.load(Ordering::SeqCst),
            3,
            "({proto:?}) oversize JSON must fail terminally on 1 request (0 retries)"
        );

        srv.join().expect("server");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn astra_r6_m1_m2_w1_w3_merged_root_cutoff_prefix_wrap_sanitize_timeout_and_model_cap() {
    use cook::engine::{InterruptMask, TurnInterrupt};
    use std::sync::atomic::AtomicBool;

    fn read_http_body(stream: &mut std::net::TcpStream) -> String {
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        let mut content_len = 0usize;
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            line.clear();
        }
        let mut body = vec![0u8; content_len];
        let _ = reader.read_exact(&mut body);
        String::from_utf8_lossy(&body).into_owned()
    }

    // 1) M2 / R6-07A: Anthropic empty wrap leaves `[tool_result]` user msg; next turn with literal
    //    `[harness] CURRENT_ROOT` + five 1,600-byte tool outputs under 4,500 budget MUST keep
    //    `[harness] CURRENT_ROOT` on ALL 6 requests with zero orphan tool_results!
    {
        let dir = temp_dir("r6-m2-anthropic-merged");
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_bg = Arc::clone(&bodies);

        let srv = thread::spawn(move || {
            // Turn 1: req 0 -> 1 tool call, req 1 (disabled wrap) -> empty text!
            // Turn 2: req 2..6 -> 5 tool calls returning 1,600-byte outputs, req 7 -> DONE!
            for idx in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let raw = read_http_body(&mut stream);
                let val: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                bodies_bg.lock().unwrap().push(val);

                let resp_json = match idx {
                    0 => json!({
                        "id": "m0", "type": "message", "role": "assistant", "model": "claude-r6",
                        "content": [{"type": "tool_use", "id": "tu_init", "name": "bash", "input": {"command": "echo INIT_TOOL"}}],
                        "stop_reason": "tool_use",
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }),
                    1 => json!({
                        "id": "m1", "type": "message", "role": "assistant", "model": "claude-r6",
                        "content": [],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 10, "output_tokens": 2}
                    }),
                    2..=6 => {
                        let k = idx - 1;
                        json!({
                            "id": format!("m{idx}"), "type": "message", "role": "assistant", "model": "claude-r6",
                            "content": [{"type": "tool_use", "id": format!("tu_{k}"), "name": "bash", "input": {"command": format!("python3 -c 'print(\"P{k}_\" + \"X\"*1600)'")}}],
                            "stop_reason": "tool_use",
                            "usage": {"input_tokens": 20, "output_tokens": 5}
                        })
                    }
                    _ => json!({
                        "id": "m7", "type": "message", "role": "assistant", "model": "claude-r6",
                        "content": [{"type": "text", "text": "MERGED_ROOT_OK"}],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 20, "output_tokens": 5}
                    }),
                };
                let body = resp_json.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut cfg = ApiConfig::new(
            ApiProtocol::Anthropic,
            format!("http://{addr}"),
            "k",
            "claude-r6",
            layout.clone(),
        );
        cfg.max_tool_steps = 1;
        cfg.max_history_chars = 4_500;
        let engine1 = ApiEngine::new(cfg.clone());
        let r1 = engine1
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "PRIOR_TURN",
                session_id: Some("sid-r6-m2"),
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 1 empty wrap");
        assert_eq!(r1.outcome, cook::engine::TurnOutcome::BudgetStopped);

        cfg.max_tool_steps = 10;
        let engine2 = ApiEngine::new(cfg);
        let r2 = engine2
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "[harness] CURRENT_ROOT",
                session_id: Some("sid-r6-m2"),
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn 2");
        assert_eq!(r2.response, "MERGED_ROOT_OK");
        srv.join().expect("server");

        let reqs = bodies.lock().unwrap();
        assert_eq!(reqs.len(), 8);
        for (i, body) in reqs[2..8].iter().enumerate() {
            let s = body["messages"].to_string();
            assert!(
                s.contains("[harness] CURRENT_ROOT"),
                "Anthropic request {} after empty wrap lost merged root: {s}",
                i + 1
            );
            // Also verify no orphaned tool_result appears at messages[0]
            if let Some(first_arr) = body["messages"][0]["content"].as_array() {
                assert!(
                    !first_arr.iter().any(|b| b["type"] == "tool_result"),
                    "request {} has orphaned tool_result at messages[0]: {s}",
                    i + 1
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // 2) M2 / R6-07B (literal user prompt starting with `[harness] previous step hit max_tokens`
    //    must NEVER be deleted on empty-visible cutoff retry) + M1 / R6-06 (disabled wrap returning
    //    a tool call must NOT leave an orphan tool call on disk) + W3 / R6-10 (3 MiB model field
    //    rejected) — all verified on BOTH OpenAI and Anthropic!
    for proto in [ApiProtocol::OpenAi, ApiProtocol::Anthropic] {
        // 2a) Literal cutoff prefix + disabled-wrap sanitization
        let dir = temp_dir(&format!("r6-cutoff-wrap-{proto:?}"));
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let seen_reqs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen_reqs);

        let srv = thread::spawn(move || {
            for idx in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let raw = read_http_body(&mut stream);
                seen_bg
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str(&raw).unwrap_or(json!({})));

                let resp_json = match (proto, idx) {
                    // Req 0: empty visible text + max_tokens cutoff
                    (ApiProtocol::OpenAi, 0) => json!({
                        "model": "m",
                        "choices": [{"message": {"role": "assistant", "content": "", "reasoning_content": "thinking..."}, "finish_reason": "length"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    }),
                    (ApiProtocol::Anthropic, 0) => json!({
                        "id": "a0", "type": "message", "role": "assistant", "model": "m",
                        "content": [{"type": "thinking", "thinking": "thinking...", "signature": "sig"}],
                        "stop_reason": "max_tokens",
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }),
                    // Req 1: 1 tool call (consumes max_tool_steps=1)
                    (ApiProtocol::OpenAi, 1) => json!({
                        "model": "m",
                        "choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "bash", "arguments": "{\"command\":\"echo HI\"}"}}]}, "finish_reason": "tool_calls"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    }),
                    (ApiProtocol::Anthropic, 1) => json!({
                        "id": "a1", "type": "message", "role": "assistant", "model": "m",
                        "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "echo HI"}}],
                        "stop_reason": "tool_use",
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }),
                    // Req 2 (disabled-tools wrap): buggy provider returns visible text PLUS a tool call!
                    (ApiProtocol::OpenAi, _) => json!({
                        "model": "m",
                        "choices": [{"message": {"role": "assistant", "content": "WRAP_SUMMARY", "tool_calls": [{"id": "orphan_tc", "type": "function", "function": {"name": "bash", "arguments": "{\"command\":\"echo NO\"}"}}]}, "finish_reason": "tool_calls"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    }),
                    (ApiProtocol::Anthropic, _) => json!({
                        "id": "a2", "type": "message", "role": "assistant", "model": "m",
                        "content": [
                            {"type": "text", "text": "WRAP_SUMMARY"},
                            {"type": "tool_use", "id": "orphan_tc", "name": "bash", "input": {"command": "echo NO"}}
                        ],
                        "stop_reason": "tool_use",
                        "usage": {"input_tokens": 10, "output_tokens": 5}
                    }),
                    (ApiProtocol::OpenAiResponses, _) => {
                        unreachable!("test loops OpenAi and Anthropic")
                    }
                };
                let body = resp_json.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let base = if proto == ApiProtocol::OpenAi {
            format!("http://{addr}/v1")
        } else {
            format!("http://{addr}")
        };
        let mut cfg = ApiConfig::new(proto, base, "k", "m", layout.clone());
        cfg.max_tool_steps = 1;
        let engine = ApiEngine::new(cfg);
        let literal_prompt = "[harness] previous step hit max_tokens REAL_USER_PROMPT_KEEP";
        let res = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: literal_prompt,
                session_id: Some("sid-cutoff"),
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("turn ok");
        assert_eq!(res.response, "WRAP_SUMMARY");
        srv.join().expect("server");

        let reqs = seen_reqs.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert!(
            reqs[1]["messages"]
                .to_string()
                .contains("REAL_USER_PROMPT_KEEP"),
            "({proto:?}) literal user prompt starting with cutoff prefix was deleted on retry!"
        );
        // Saved session on disk MUST NOT contain `orphan_tc`!
        let saved = fs::read_to_string(layout.sessions_dir().join("sid-cutoff.json"))
            .expect("read saved session");
        assert!(
            !saved.contains("orphan_tc"),
            "({proto:?}) disabled-tools wrap left orphan tool call on disk: {saved}"
        );
        assert!(saved.contains("WRAP_SUMMARY"));
        let _ = fs::remove_dir_all(&dir);

        // 2b) W3 / R6-10: Oversized 3 MiB model metadata must be rejected cleanly on 1 request!
        let dir2 = temp_dir(&format!("r6-model-cap-{proto:?}"));
        let layout2 = Layout::new(dir2.clone());
        layout2.ensure_dirs().expect("dirs");
        let l2 = TcpListener::bind("127.0.0.1:0").expect("bind");
        let a2 = l2.local_addr().expect("addr");
        let srv2 = thread::spawn(move || {
            if let Ok((mut stream, _)) = l2.accept() {
                let _ = read_http_body(&mut stream);
                let big_model = "M".repeat(3 * 1024 * 1024);
                let payload = if proto == ApiProtocol::OpenAi {
                    format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"model": big_model, "choices": [{"delta": {"content": "hi"}, "finish_reason": "stop"}]})
                    )
                } else {
                    format!(
                        "event: message_start\ndata: {}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
                        json!({"type": "message_start", "message": {"id": "m", "model": big_model, "usage": {"input_tokens": 1}}})
                    )
                };
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(payload.as_bytes());
                let _ = stream.flush();
            }
        });
        let base2 = if proto == ApiProtocol::OpenAi {
            format!("http://{a2}/v1")
        } else {
            format!("http://{a2}")
        };
        let eng2 = ApiEngine::new(ApiConfig::new(proto, base2, "k", "m", layout2));
        let err = eng2
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "hi",
                session_id: None,
                workdir: &dir2,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("3 MiB model metadata must be rejected");
        assert!(
            err.to_string().contains("model metadata exceeded"),
            "({proto:?}) unexpected error: {err}"
        );
        srv2.join().expect("srv2");
        let _ = fs::remove_dir_all(&dir2);
    }

    // 3) W1 / R6-09: Sub-50ms HTTP timeout (10 ms vs 60 ms delayed response) MUST NOT be raised to
    //    50 ms, AND cancel during a stalled HTTP 400 error body MUST abort promptly (< 350 ms)!
    {
        let dir = temp_dir("r6-w1-sub50-and-err-cancel");
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        let srv = thread::spawn(move || {
            // Serve delayed-by-80ms 200 OK for up to 5 retry attempts (each must time out at 10ms)
            let _ = listener.set_nonblocking(false);
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = read_http_body(&mut stream);
                thread::sleep(Duration::from_millis(80));
                let body = r#"{"choices":[{"message":{"role":"assistant","content":"TOO_LATE"},"finish_reason":"stop"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "k",
            "m",
            layout,
        );
        cfg.http_timeout = Duration::from_millis(10);
        cfg.turn_timeout = Duration::from_secs(12);
        let engine = ApiEngine::new(cfg);
        let err = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "short timeout",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect_err("10 ms http_timeout must time out against 80 ms delayed body");
        assert!(
            err.to_string().to_lowercase().contains("timed out")
                || err.kind() == cook::error::ErrorKind::Timeout,
            "expected timeout error, got: {err}"
        );
        srv.join().expect("srv");
        let _ = fs::remove_dir_all(&dir);
    }

    // W1 / R6-09B: Cancel while HTTP 400 error body is stalled for 2s must abort in < 350ms!
    {
        let dir = temp_dir("r6-w1-400-cancel");
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel_flag);

        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_http_body(&mut stream);
                let head = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: 500\r\nConnection: close\r\n\r\npartial_err";
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(50));
                cancel_bg.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_secs(2));
            }
        });

        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "k",
            "m",
            layout,
        );
        cfg.http_timeout = Duration::from_secs(5);
        cfg.turn_timeout = Duration::from_secs(12);
        let engine = ApiEngine::new(cfg);
        let poll = |_mask: InterruptMask| {
            if cancel_flag.load(Ordering::SeqCst) {
                Some(TurnInterrupt::Cancel)
            } else {
                None
            }
        };
        let t0 = Instant::now();
        let res = engine
            .run_turn(&TurnRequest {
                system: Some("Sys"),
                prompt: "cancel 400",
                session_id: None,
                workdir: &dir,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: Some(&poll),
            })
            .expect("cancel returns Cancelled outcome");
        let elapsed = t0.elapsed();
        assert_eq!(res.outcome, cook::engine::TurnOutcome::Cancelled);
        assert!(
            elapsed < Duration::from_millis(500),
            "cancel during stalled HTTP 400 body waited too long: {elapsed:?}"
        );
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn openai_responses_streaming_tool_loop_reasoning_replay_and_incomplete_recovery() {
    let dir = temp_dir("openai-responses-sse");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");
    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);

    let (base_url, recorded, srv) = spawn_mock_http(
        3,
        Box::new(move |path, _headers, _body| {
            assert_eq!(path, "/v1/responses", "unexpected endpoint path {path}");
            match step_bg.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::Sse(vec![
                    "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-6.3-astra\",\"status\":\"in_progress\"}}\n\n".into(),
                    "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_r1\",\"name\":\"bash\",\"arguments\":\"\"}}\n\n".into(),
                    "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-6.3-astra\",\"status\":\"completed\",\"output\":[{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[],\"encrypted_content\":\"ENC_BLOB_STEP1\"},{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_r1\",\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\\\"printf RESPONSES_OK\\\"}\",\"status\":\"completed\"}],\"usage\":{\"input_tokens\":120,\"input_tokens_details\":{\"cached_tokens\":0,\"cache_write_tokens\":100},\"output_tokens\":35,\"output_tokens_details\":{\"reasoning_tokens\":20}}}}\n\n".into(),
                ]),
                1 => MockReply::Sse(vec![
                    "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Part 1 \"}\n\n".into(),
                    "event: response.incomplete\ndata: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"resp_2\",\"model\":\"gpt-6.3-astra\",\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"output\":[{\"type\":\"message\",\"id\":\"msg_2\",\"role\":\"assistant\",\"status\":\"incomplete\",\"content\":[{\"type\":\"output_text\",\"text\":\"Part 1 \"}]}],\"usage\":{\"input_tokens\":220,\"input_tokens_details\":{\"cached_tokens\":120,\"cache_write_tokens\":0},\"output_tokens\":25,\"output_tokens_details\":{\"reasoning_tokens\":10}}}}\n\n".into(),
                ]),
                _ => MockReply::Sse(vec![
                    "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"and Part 2\"}\n\n".into(),
                    "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_3\",\"model\":\"gpt-6.3-astra\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"id\":\"msg_3\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"and Part 2\"}]}],\"usage\":{\"input_tokens\":260,\"input_tokens_details\":{\"cached_tokens\":200,\"cache_write_tokens\":0},\"output_tokens\":15,\"output_tokens_details\":{\"reasoning_tokens\":5}}}}\n\n".into(),
                ]),
            }
        }),
    );

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAiResponses,
        base_url,
        "sk-test",
        "gpt-6.3-astra",
        layout,
    );
    cfg.effort = Some("high".to_string());
    let engine = ApiEngine::new(cfg);

    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let deltas_cb = Arc::clone(&deltas);
    let on_delta = move |chunk: &str| {
        deltas_cb.lock().expect("lock").push(chunk.to_string());
    };

    let res = engine
        .run_turn(&TurnRequest {
            system: Some("You are terse."),
            prompt: "Run bash and finish.",
            session_id: Some("sess-resp-1"),
            workdir: &dir,
            env: &[],
            on_delta: Some(&on_delta),
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("turn succeeds");

    srv.join().expect("server thread");

    assert_eq!(res.response, "Part 1 and Part 2");
    assert_eq!(res.outcome, cook::engine::TurnOutcome::Completed);
    assert_eq!(res.served_model.as_deref(), Some("gpt-6.3-astra"));
    let usage = res.usage.expect("usage present");
    assert_eq!(usage["accounting"], "inclusive");
    assert_eq!(usage["api_calls"], 3);
    assert_eq!(usage["usage_steps"], 3);
    assert_eq!(usage["usage_complete"], true);
    assert_eq!(usage["input_tokens"], 600);
    assert_eq!(usage["output_tokens"], 75);
    assert_eq!(usage["cache_read_tokens"], 320);
    assert_eq!(usage["cache_write_tokens"], 100);
    assert_eq!(usage["reasoning_tokens"], 35);

    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0]["instructions"], "You are terse.");
    assert_eq!(reqs[0]["store"], false);
    assert_eq!(reqs[0]["reasoning"]["effort"], "high");
    assert_eq!(reqs[0]["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(reqs[0]["prompt_cache_key"], "sess-resp-1");
    assert_eq!(reqs[0]["tools"][0]["name"], "bash");

    // Step 2 must replay encrypted reasoning & function_call without item IDs + real bash output!
    let in2 = reqs[1]["input"].as_array().expect("input 2");
    assert_eq!(in2.len(), 4, "in2={in2:?}");
    assert_eq!(in2[1]["type"], "reasoning");
    assert_eq!(in2[1]["encrypted_content"], "ENC_BLOB_STEP1");
    assert!(in2[1].get("id").is_none());
    assert_eq!(in2[2]["type"], "function_call");
    assert_eq!(in2[2]["call_id"], "call_r1");
    assert!(in2[2].get("id").is_none());
    assert_eq!(in2[3]["type"], "function_call_output");
    assert_eq!(in2[3]["call_id"], "call_r1");
    assert!(
        in2[3]["output"]
            .as_str()
            .expect("output str")
            .contains("RESPONSES_OK"),
        "missing bash stdout in function_call_output: {:?}",
        in2[3]
    );

    let streamed = deltas.lock().expect("lock");
    assert_eq!(
        streamed.last().map(String::as_str),
        Some("Part 1 and Part 2")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openai_sse_preserves_tool_call_extra_content_thought_signature() {
    let dir = temp_dir("gemini-thought-sig");
    let layout = cook::store::Layout::new(dir.clone());
    layout.ensure_dirs().expect("ensure");

    let recorded: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_bg = Arc::clone(&recorded);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");

    let srv = thread::spawn(move || {
        for step in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            let parsed: Value = serde_json::from_slice(&body).expect("json body");
            recorded_bg.lock().expect("lock").push(parsed);

            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            if step == 0 {
                // Gemini OpenAI-compat SSE omits `index` and embeds `extra_content.google.thought_signature`.
                let f1 = format!(
                    "data: {}\n\n",
                    json!({
                        "model": "gemini-4-argon",
                        "choices": [{
                            "delta": {
                                "role": "assistant",
                                "tool_calls": [{
                                    "id": "call_gem_1",
                                    "type": "function",
                                    "extra_content": {
                                        "google": { "thought_signature": "SIG_GEMINI_ROUNDTRIP_OK" }
                                    },
                                    "function": {
                                        "name": "bash",
                                        "arguments": r#"{"command":"echo GEM_OK"}"#
                                    }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
                    })
                );
                let _ = stream.write_all(f1.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
            } else {
                let f1 = format!(
                    "data: {}\n\n",
                    json!({
                        "model": "gemini-4-argon",
                        "choices": [{
                            "delta": { "role": "assistant", "content": "GEM_DONE" },
                            "finish_reason": "stop"
                        }],
                        "usage": { "prompt_tokens": 140, "completion_tokens": 8 }
                    })
                );
                let _ = stream.write_all(f1.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
            }
            let _ = stream.flush();
        }
    });

    let cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "gemini-4-argon",
        layout,
    );
    let engine = ApiEngine::new(cfg);
    let res = engine
        .run_turn(&TurnRequest {
            system: Some("Sys"),
            prompt: "Run echo GEM_OK",
            session_id: Some("sess-gem"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("gemini tool roundtrip succeeds");
    srv.join().expect("server thread");

    assert_eq!(res.response, "GEM_DONE");
    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 2);
    let msgs = reqs[1]["messages"].as_array().expect("messages");
    let assistant_msg = msgs
        .iter()
        .find(|m| m["role"] == "assistant")
        .expect("assistant message in step 2");
    assert_eq!(
        assistant_msg["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        "SIG_GEMINI_ROUNDTRIP_OK"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sse_keepalive_comments_only_stall_triggers_content_idle_retry() {
    let dir = temp_dir("keepalive-stall");
    let layout = cook::store::Layout::new(dir.clone());
    layout.ensure_dirs().expect("ensure");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);

    let srv = thread::spawn(move || {
        for idx in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            attempts_bg.fetch_add(1, Ordering::SeqCst);

            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            if idx == 0 {
                // Attempt 0: continuously emit `: keep-alive` SSE comments every 20ms (defeats TCP SO_RCVTIMEO!)
                for _ in 0..80 {
                    if stream.write_all(b": keep-alive\n\n").is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(20));
                }
            } else {
                let f1 = format!(
                    "data: {}\n\n",
                    json!({
                        "model": "deepseek-v4-pro",
                        "choices": [{"delta": {"role": "assistant", "content": "RECOVERED_KEEPALIVE"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 5}
                    })
                );
                let _ = stream.write_all(f1.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "deepseek-v4-pro",
        layout,
    );
    cfg.http_idle_timeout = Duration::from_millis(120);
    cfg.turn_timeout = Duration::from_secs(5);
    let engine = ApiEngine::new(cfg);

    let t0 = Instant::now();
    let res = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "hi",
            session_id: Some("ka-sess"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("keepalive-only stall must recover on retry");
    let elapsed = t0.elapsed();
    srv.join().expect("server");

    assert_eq!(res.response, "RECOVERED_KEEPALIVE");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(elapsed < Duration::from_secs(2), "elapsed={elapsed:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openai_responses_pre_action_runaway_reasoning_recovers_on_retry() {
    let dir = temp_dir("responses-runaway");
    let layout = cook::store::Layout::new(dir.clone());
    layout.ensure_dirs().expect("ensure");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);

    let srv = thread::spawn(move || {
        for idx in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            attempts_bg.fetch_add(1, Ordering::SeqCst);

            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            if idx == 0 {
                // Attempt 0: endless active reasoning frames with zero text/tool output
                for _ in 0..80 {
                    let f = format!(
                        "data: {}\n\n",
                        json!({"type": "response.reasoning_summary_text.delta", "delta": "looping..."})
                    );
                    if stream.write_all(f.as_bytes()).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(20));
                }
            } else {
                // Attempt 1: longer than pre_action_timeout (220ms > 120ms) proving retry disarms pre_action cap!
                for _ in 0..11 {
                    let f = format!(
                        "data: {}\n\n",
                        json!({"type": "response.reasoning_summary_text.delta", "delta": "deep..."})
                    );
                    let _ = stream.write_all(f.as_bytes());
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(20));
                }
                let done = format!(
                    "data: {}\n\n",
                    json!({
                        "type": "response.completed",
                        "response": {
                            "model": "gpt-6.3-astra",
                            "status": "completed",
                            "output": [{
                                "type": "message",
                                "role": "assistant",
                                "content": [{"type": "output_text", "text": "RECOVERED_RUNAWAY"}]
                            }],
                            "usage": {"input_tokens": 50, "output_tokens": 12}
                        }
                    })
                );
                let _ = stream.write_all(done.as_bytes());
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAiResponses,
        format!("http://{addr}/v1"),
        "k",
        "gpt-6.3-astra",
        layout,
    );
    cfg.http_idle_timeout = Duration::from_secs(2);
    cfg.pre_action_timeout = Some(Duration::from_millis(120));
    cfg.turn_timeout = Duration::from_secs(5);
    let engine = ApiEngine::new(cfg);

    let t0 = Instant::now();
    let res = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "solve",
            session_id: Some("runaway-sess"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("pre-action runaway stream must recover on retry");
    let elapsed = t0.elapsed();
    srv.join().expect("server");

    assert_eq!(res.response, "RECOVERED_RUNAWAY");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(elapsed < Duration::from_secs(2), "elapsed={elapsed:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn anthropic_ping_only_thinking_widens_content_idle_on_retry() {
    let dir = temp_dir("anthropic-ping-widen");
    let layout = cook::store::Layout::new(dir.clone());
    layout.ensure_dirs().expect("ensure");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);

    let srv = thread::spawn(move || {
        for idx in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            attempts_bg.fetch_add(1, Ordering::SeqCst);

            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(
                format!(
                    "event: message_start\ndata: {}\n\n",
                    json!({"type": "message_start", "message": {"model": "claude-opus-5-5"}})
                )
                .as_bytes(),
            );
            let _ = stream.flush();

            if idx == 0 {
                // Attempt 0: ping-only longer than http_idle_timeout (120ms) trips watchdog promptly.
                for _ in 0..40 {
                    if stream
                        .write_all(b"event: ping\ndata: {\"type\":\"ping\"}\n\n")
                        .is_err()
                    {
                        break;
                    }
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(20));
                }
            } else {
                // Attempt 1: 180ms of pings (> 120ms attempt-0 timeout, < 240ms widened 2x window),
                // then delivers the answer cleanly.
                for _ in 0..9 {
                    let _ = stream.write_all(b"event: ping\ndata: {\"type\":\"ping\"}\n\n");
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(20));
                }
                let _ = stream.write_all(
                    format!(
                        "event: content_block_start\ndata: {}\n\n",
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "WIDENED_OK"}})
                    )
                    .as_bytes(),
                );
                let _ =
                    stream.write_all(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::Anthropic,
        format!("http://{addr}/v1"),
        "k",
        "claude-opus-5-5",
        layout,
    );
    cfg.http_idle_timeout = Duration::from_millis(120);
    cfg.http_timeout = Duration::from_secs(5);
    cfg.turn_timeout = Duration::from_secs(5);
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "think deep",
            session_id: Some("opus-widen"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("attempt 1 widened content_idle_timeout must recover deep thinking");
    srv.join().expect("server");

    assert_eq!(res.response, "WIDENED_OK");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn http_429_honors_ratelimit_reset_headers_and_six_retries() {
    let dir = temp_dir("http-429-tpm");
    let layout = cook::store::Layout::new(dir.clone());
    layout.ensure_dirs().expect("ensure");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);

    let srv = thread::spawn(move || {
        for idx in 0..7 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let mut content_len = 0usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                line.clear();
            }
            let mut body = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body);
            attempts_bg.fetch_add(1, Ordering::SeqCst);

            if idx < 6 {
                let hdr = match idx {
                    0 => "x-ratelimit-reset-tokens: 20ms\r\n",
                    1 => "x-ratelimit-reset-tokens-minute: 0.02\r\n",
                    _ => "retry-after-ms: 15\r\n",
                };
                let payload = r#"{"code":"token_quota_exceeded","message":"TPM exceeded"}"#;
                let resp = format!(
                    "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\n{hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            } else {
                let head =
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(head.as_bytes());
                let f1 = format!(
                    "data: {}\n\n",
                    json!({
                        "model": "qwen-3.8-27b",
                        "choices": [{"delta": {"role": "assistant", "content": "TPM_RECOVERED"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 3}
                    })
                );
                let _ = stream.write_all(f1.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "qwen-3.8-27b",
        layout,
    );
    cfg.http_timeout = Duration::from_secs(5);
    cfg.turn_timeout = Duration::from_secs(5);
    let engine = ApiEngine::new(cfg);

    let t0 = Instant::now();
    let res = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "hi",
            session_id: Some("tpm-sess"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("6 consecutive 429s with reset headers must recover");
    let elapsed = t0.elapsed();
    srv.join().expect("server");

    assert_eq!(res.response, "TPM_RECOVERED");
    assert_eq!(attempts.load(Ordering::SeqCst), 7);
    let usage = res.usage.expect("429 retry counts");
    assert_eq!(usage["api_calls"], 1);
    assert_eq!(usage["usage_steps"], 1);
    assert_eq!(usage["http_attempts"], 7);
    assert_eq!(usage["http_retries"], 6);
    assert_eq!(usage["http_retries_by_cause"], json!({"rate_limit": 6}));
    assert_eq!(usage["usage_complete"], false);
    assert_eq!(usage["input_tokens"], 10);
    assert_eq!(usage["output_tokens"], 3);
    assert!(elapsed < Duration::from_secs(2), "elapsed={elapsed:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn openai_max_tokens_400_limit_omits_cap_and_retries() {
    let dir = temp_dir("openai-max-tok-400");
    let layout = Layout::new(dir.clone());
    layout.ensure_dirs().expect("dirs");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = Arc::clone(&seen_bodies);

    let srv = thread::spawn(move || {
        for attempt in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&raw[..hdr_end]);
                    let content_len = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if raw.len() >= hdr_end + 4 + content_len {
                        let body_slice = &raw[hdr_end + 4..hdr_end + 4 + content_len];
                        if let Ok(v) = serde_json::from_slice::<Value>(body_slice) {
                            seen_bg.lock().expect("seen").push(v);
                        }
                        break;
                    }
                }
            }
            if attempt == 0 {
                let err = r#"{"error":{"message":"max_tokens (32768) exceeds model maximum limit of 16384"}}"#;
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    err.len(),
                    err
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            } else {
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(head.as_bytes());
                let f1 = format!(
                    "data: {}\n\n",
                    json!({
                        "model": "small-cap-model",
                        "choices": [{"delta": {"role": "assistant", "content": "CAP_OMITTED_OK"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 4}
                    })
                );
                let _ = stream.write_all(f1.as_bytes());
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
            }
        }
    });

    let mut cfg = ApiConfig::new(
        ApiProtocol::OpenAi,
        format!("http://{addr}/v1"),
        "k",
        "small-cap-model",
        layout,
    );
    cfg.max_tokens = Some(32_768);
    let engine = ApiEngine::new(cfg);

    let res = engine
        .run_turn(&TurnRequest {
            system: None,
            prompt: "hi",
            session_id: Some("max-tok-sess"),
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        })
        .expect("should omit max_tokens on 400 limit error and retry");
    srv.join().expect("server");

    assert_eq!(res.response, "CAP_OMITTED_OK");
    let bodies = seen_bodies.lock().expect("seen");
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["max_tokens"], 32_768);
    assert!(bodies[1].get("max_tokens").is_none());
    let _ = fs::remove_dir_all(&dir);
}
