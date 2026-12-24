//! Protocol codecs for OpenAI Chat Completions, OpenAI Responses, and Anthropic Messages (SSE & JSON).
//!
//! Normalizes both wire protocols into a single [`StepOutput`] stream event contract:
//! - Captures OpenAI `reasoning_content` / `reasoning` and Anthropic `thinking` / `redacted_thinking`
//!   blocks for turn-scoped interleaved thinking
//! - Shared bounded WHATWG-compliant SSE reader (handles `\r`/`\n`/`\r\n`, multi-line `data:`,
//!   inline `event: error`, mid-stream cancel checks, and full body drain after `[DONE]` so
//!   `ureq` returns HTTP/1.1 keep-alive sockets to its connection pool)
//! - Rejects premature SSE EOF (`StopReason::PrematureEof`) instead of accepting truncated replies
//! - Tracks explicit `finish_reason` / `stop_reason` (`MaxTokens`, `Refusal`, `ToolUse`, `EndTurn`)
//! - Preserves exact provider token-accounting semantics ([`TokenAccounting::Inclusive`] vs
//!   [`TokenAccounting::Exclusive`]) so prompt-cache hit rates are never double-counted
//! - Emits single-source tool schemas and pure, side-effect-free response parsing

use crate::api_engine::tools::{truncate_chars, ToolOutput};
use crate::api_engine::{ApiConfig, ApiProtocol};
use crate::engine::StreamCallback;
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Maximum single SSE line length (4 MiB) to guard against runaway/malformed server frames.
const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum aggregate `data:` bytes accumulated across a single multi-line SSE event (8 MiB).
const MAX_SSE_EVENT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum `data:` lines allowed inside a single SSE event.
const MAX_SSE_EVENT_LINES: usize = 65_536;
/// Maximum aggregate decoded content bytes (`text` + `reasoning`/`thinking` + tool ids/names/args)
/// retained in RAM for one model step (16 MiB).
const MAX_SSE_CONTENT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum raw SSE wire bytes read across one model step including comments, event names, and
/// delimiters (128 MiB). Streaming reasoning models wrap each 1-token delta (~4 B) in a ~400-500 B
/// JSON envelope, so a legitimate 50k-token step transfers >20 MiB on the wire for ~200 KiB RAM.
const MAX_SSE_WIRE_BYTES: usize = 128 * 1024 * 1024;
/// Maximum distinct tool calls / content blocks retained in a single model step.
const MAX_SSE_TOOL_CALLS: usize = 256;
const MAX_SSE_BLOCKS: usize = 256;
/// Maximum byte length of retained provider `model` metadata so oversized metadata cannot escape
/// the per-step retained content budget.
const MAX_SERVED_MODEL_BYTES: usize = 4_096;

/// Exact reversible edit record for an uncommitted live steer appended to `messages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SteerUndo {
    /// A brand-new message was pushed onto `messages`.
    PushedMessage,
    /// A text block was appended to the existing last `user` message's `content` array (Anthropic).
    AppendedBlock,
}
/// Maximum trailing bytes drained after a terminal marker (`[DONE]` / `message_stop`) to let
/// `ureq`'s `PoolReturnRead` hit EOF and return the socket to the keep-alive pool.
const MAX_TRAILING_DRAIN_BYTES: usize = 8 * 1024;
/// Upper wall-clock bound on post-marker EOF drain so stalled peers never hang the turn.
const MAX_TRAILING_DRAIN_TIME: Duration = Duration::from_millis(50);

/// Why an in-flight SSE stream was aborted mid-response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StreamAbort {
    /// Explicit operator cancel (`cook ctl cancel`).
    Cancel,
    /// Turn wall-clock deadline reached; caller should hand off to graceful wrap-up.
    Deadline,
    /// Application-level stream stall (keepalive-only silence or pre-actionable runaway stream);
    /// caller may retry cleanly if turn budget remains.
    Stalled(&'static str),
}

/// Application-level SSE progress watchdog configuration.
#[derive(Debug, Clone, Copy)]
pub(super) struct StreamWatchdogConfig {
    /// Maximum wall time allowed between real semantic deltas (ignoring `: keep-alive` / `ping`).
    pub(super) content_idle_timeout: Duration,
    /// Optional cap on pure pre-actionable streaming (before first text or tool call starts),
    /// allowing early recovery from server-side runaway reasoning loops while turn budget remains.
    pub(super) pre_action_timeout: Option<Duration>,
}

struct StreamWatchdog {
    started_at: Instant,
    last_progress_at: Cell<Instant>,
    saw_actionable: Cell<bool>,
    cfg: StreamWatchdogConfig,
}

impl StreamWatchdog {
    fn new(cfg: StreamWatchdogConfig) -> Self {
        let now = Instant::now();
        Self {
            started_at: now,
            last_progress_at: Cell::new(now),
            saw_actionable: Cell::new(false),
            cfg,
        }
    }

    fn note_progress(&self) {
        self.last_progress_at.set(Instant::now());
    }

    fn note_actionable(&self) {
        self.last_progress_at.set(Instant::now());
        self.saw_actionable.set(true);
    }

    fn check(&self) -> Option<StreamAbort> {
        let now = Instant::now();
        if now.saturating_duration_since(self.last_progress_at.get())
            >= self.cfg.content_idle_timeout
        {
            return Some(StreamAbort::Stalled(
                "SSE stream stalled without semantic content progress",
            ));
        }
        if !self.saw_actionable.get() {
            if let Some(cap) = self.cfg.pre_action_timeout {
                if now.saturating_duration_since(self.started_at) >= cap {
                    return Some(StreamAbort::Stalled(
                        "SSE stream exceeded pre-actionable reasoning cap",
                    ));
                }
            }
        }
        None
    }
}

/// Whether a provider's reported `input_tokens` already includes `cache_read_tokens`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TokenAccounting {
    /// OpenAI / Fireworks / DeepSeek / Moonshot: `prompt_tokens` includes `cached_tokens`.
    #[default]
    Inclusive,
    /// Anthropic Messages: `input_tokens` excludes `cache_read_input_tokens` and
    /// `cache_creation_input_tokens`.
    Exclusive,
}

impl From<ApiProtocol> for TokenAccounting {
    fn from(protocol: ApiProtocol) -> Self {
        match protocol {
            ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => Self::Inclusive,
            ApiProtocol::Anthropic => Self::Exclusive,
        }
    }
}

/// Terminal stop status of a single model step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopReason {
    /// Normal assistant completion without further tool calls.
    EndTurn,
    /// Assistant requested one or more tool calls.
    ToolUse,
    /// Response hit `max_tokens` / `length` cap.
    MaxTokens,
    /// Provider safety classifier refused the response.
    Refusal,
    /// Stream reached EOF without a protocol terminal marker (`[DONE]`, `finish_reason`, or `message_stop`).
    PrematureEof,
}

/// How tools are advertised on a model request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolMode {
    /// Tools enabled with provider auto-choice.
    Auto,
    /// Keep tool schema in prompt prefix (preserving KV cache and tool history validity) while
    /// disabling tool execution via `tool_choice: "none"` / `{"type": "none"}`.
    DisabledKeepSchema,
    /// Omit `tools` entirely (fallback for endpoints that reject `tool_choice: none`).
    OmitTools,
}

/// Parsed tool invocation emitted by either OpenAI or Anthropic.
#[derive(Debug, Clone)]
pub(super) struct ToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) raw_arguments: String,
    pub(super) input: Value,
    /// Present when the model emitted malformed JSON arguments (prevents executing broken fragments).
    pub(super) parse_error: Option<String>,
    /// Optional provider extension metadata on OpenAI-compatible tool calls
    /// (e.g. Google Gemini `extra_content.google.thought_signature`), preserved verbatim on replay.
    pub(super) extra_content: Option<Value>,
}

#[derive(Default)]
struct OpenAiToolCallAcc {
    id: String,
    name: String,
    raw_args: String,
    extra_content: Option<Value>,
}

/// Token & prompt-cache telemetry extracted from one LLM API step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct StepUsage {
    pub(super) accounting: TokenAccounting,
    pub(super) observed: bool,
    pub(super) saw_input: bool,
    pub(super) saw_output: bool,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) cache_read_tokens: u64,
    pub(super) cache_write_tokens: u64,
    pub(super) reasoning_tokens: u64,
}

impl StepUsage {
    /// Total prompt tokens presented to the model for this step (inclusive of cached reads/writes).
    #[must_use]
    pub(super) fn context_tokens(&self) -> u64 {
        match self.accounting {
            TokenAccounting::Inclusive => self.input_tokens,
            TokenAccounting::Exclusive => self
                .input_tokens
                .saturating_add(self.cache_read_tokens)
                .saturating_add(self.cache_write_tokens),
        }
    }

    fn merge_openai(&mut self, u: &Value) {
        self.accounting = TokenAccounting::Inclusive;
        if let Some(n) = u
            .get("prompt_tokens")
            .or_else(|| u.get("input_tokens"))
            .and_then(Value::as_u64)
        {
            self.input_tokens = n;
            self.saw_input = true;
        }
        if let Some(n) = u
            .get("completion_tokens")
            .or_else(|| u.get("output_tokens"))
            .and_then(Value::as_u64)
        {
            self.output_tokens = n;
            self.saw_output = true;
        }
        self.observed = self.saw_input && self.saw_output;
        if let Some(n) = u
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .or_else(|| {
                u.get("input_tokens_details")
                    .and_then(|d| d.get("cached_tokens"))
            })
            .or_else(|| u.get("prompt_cache_hit_tokens"))
            .or_else(|| u.get("cached_tokens"))
            .and_then(Value::as_u64)
        {
            self.cache_read_tokens = n;
        }
        if let Some(n) = u
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cache_write_tokens"))
            .or_else(|| {
                u.get("input_tokens_details")
                    .and_then(|d| d.get("cache_write_tokens"))
            })
            .or_else(|| u.get("cache_write_tokens"))
            .and_then(Value::as_u64)
        {
            self.cache_write_tokens = n;
        }
        if let Some(n) = u
            .get("completion_tokens_details")
            .and_then(|d| d.get("reasoning_tokens"))
            .or_else(|| {
                u.get("output_tokens_details")
                    .and_then(|d| d.get("reasoning_tokens"))
            })
            .and_then(Value::as_u64)
        {
            self.reasoning_tokens = n;
        }
    }

    fn merge_anthropic(&mut self, u: &Value) {
        self.accounting = TokenAccounting::Exclusive;
        if let Some(n) = u.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = n;
            self.saw_input = true;
        }
        if let Some(n) = u.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = n;
            self.saw_output = true;
        }
        self.observed = self.saw_input && self.saw_output;
        if let Some(n) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read_tokens = n;
        }
        if let Some(n) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
            self.cache_write_tokens = n;
        }
    }
}

/// Normalized output of one model step across both OpenAI Chat and Anthropic Messages.
pub(super) struct StepOutput {
    pub(super) text: String,
    /// Captured chain-of-thought text (OpenAI `reasoning_content` or Anthropic `thinking`) for
    /// `MaxTokens` thought-tail handoff even when truncated before a signature arrives.
    pub(super) thinking: String,
    pub(super) tool_calls: Vec<ToolCall>,
    pub(super) assistant_message: Value,
    /// True when `assistant_message` holds non-empty text, tool calls, or preserved thinking blocks.
    pub(super) has_assistant_content: bool,
    pub(super) served_model: Option<String>,
    pub(super) usage: StepUsage,
    pub(super) stop_reason: StopReason,
}

struct ToolSpec {
    name: &'static str,
    description: &'static str,
    parameters: fn() -> Value,
}

const TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        name: "bash",
        description: "Run a bash -c command in the workspace (stateless cwd per call; also runs `cook ctl`). Multiple calls run in parallel.",
        parameters: || {
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "Optional timeout in seconds (default 120)" }
                },
                "required": ["command"]
            })
        },
    },
    ToolSpec {
        name: "view_image",
        description: "Inspect a local image file (PNG, JPEG, WebP, GIF; auto-downscales >4 MiB or >4096px up to 50 MiB).",
        parameters: || {
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the image file" }
                },
                "required": ["path"]
            })
        },
    },
];

pub(super) fn openai_tools_schema() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        Value::Array(
            TOOL_SPECS
                .iter()
                .map(|spec| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": spec.name,
                            "description": spec.description,
                            "parameters": (spec.parameters)(),
                        }
                    })
                })
                .collect(),
        )
    })
}

pub(super) fn openai_responses_tools_schema() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        Value::Array(
            TOOL_SPECS
                .iter()
                .map(|spec| {
                    json!({
                        "type": "function",
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": (spec.parameters)(),
                    })
                })
                .collect(),
        )
    })
}

pub(super) fn anthropic_tools_schema() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let last_idx = TOOL_SPECS.len().saturating_sub(1);
        Value::Array(
            TOOL_SPECS
                .iter()
                .enumerate()
                .map(|(i, spec)| {
                    let mut obj = json!({
                        "name": spec.name,
                        "description": spec.description,
                        "input_schema": (spec.parameters)(),
                    });
                    if i == last_idx {
                        if let Some(map) = obj.as_object_mut() {
                            map.insert("cache_control".into(), json!({ "type": "ephemeral" }));
                        }
                    }
                    obj
                })
                .collect(),
        )
    })
}

/// Request build flags for [`build_request_body`].
#[derive(Debug, Clone, Copy)]
pub(super) struct RequestOptions<'a> {
    pub(super) tool_mode: ToolMode,
    pub(super) include_stream_usage: bool,
    /// Index in `messages` where the current user turn starts.
    pub(super) active_turn_start: usize,
    /// Echo active-turn reasoning (`reasoning_content` on Chat Completions or encrypted
    /// `reasoning` items on Responses API; auto-downgraded on HTTP 400/422).
    pub(super) send_active_reasoning: bool,
    /// Request `include: ["reasoning.encrypted_content"]` on OpenAI Responses API (auto-downgraded on 400/422).
    pub(super) send_encrypted_reasoning: bool,
    /// Optional session cache affinity key sent as `prompt_cache_key` on OpenAI Responses API.
    pub(super) prompt_cache_key: Option<&'a str>,
    /// Include multimodal image blocks (auto-downgraded to text stubs on HTTP 400/422).
    pub(super) send_images: bool,
    /// Use `max_completion_tokens` instead of `max_tokens` on OpenAI reasoning models (auto-upgraded on 400/422).
    pub(super) use_max_completion_tokens: bool,
    /// Include configured reasoning effort (`reasoning_effort` / `reasoning.effort` / `output_config.effort`).
    pub(super) send_effort: bool,
    /// Pair Anthropic `output_config.effort` with `thinking: { "type": "adaptive" }` (auto-downgraded on 400/422).
    pub(super) send_adaptive_thinking: bool,
    /// Optional per-call `max_tokens` cap override (used on 400/422 fallback for endpoints below 32k).
    pub(super) max_tokens_override: Option<u32>,
    /// Omit `max_tokens` / `max_output_tokens` on OpenAI-compatible endpoints after a 400 limit rejection.
    pub(super) omit_max_tokens: bool,
}

/// Build the wire JSON body for OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages.
pub(super) fn build_request_body(
    cfg: &ApiConfig,
    system: Option<&str>,
    messages: &[Value],
    opts: RequestOptions<'_>,
) -> Value {
    match cfg.protocol {
        ApiProtocol::OpenAi => {
            let mut api_messages = Vec::with_capacity(messages.len() + 1);
            if let Some(sys) = system.filter(|s| !s.trim().is_empty()) {
                api_messages.push(json!({ "role": "system", "content": sys }));
            }
            for (idx, msg) in messages.iter().enumerate() {
                let keep_reasoning = opts.send_active_reasoning && idx >= opts.active_turn_start;
                let wire = prepare_openai_wire_message(msg, keep_reasoning);
                api_messages.push(if opts.send_images {
                    wire
                } else {
                    strip_images_in_value(&wire)
                });
            }
            let mut body = json!({
                "model": cfg.model,
                "messages": api_messages,
                "stream": true,
            });
            if let Some(obj) = body.as_object_mut() {
                if !opts.omit_max_tokens {
                    if let Some(max_tok) = opts.max_tokens_override.or(cfg.max_tokens) {
                        let key = if opts.use_max_completion_tokens {
                            "max_completion_tokens"
                        } else {
                            "max_tokens"
                        };
                        obj.insert(key.into(), json!(max_tok));
                    }
                }
                match opts.tool_mode {
                    ToolMode::Auto => {
                        obj.insert("tools".into(), openai_tools_schema().clone());
                        obj.insert("tool_choice".into(), json!("auto"));
                    }
                    ToolMode::DisabledKeepSchema => {
                        obj.insert("tools".into(), openai_tools_schema().clone());
                        obj.insert("tool_choice".into(), json!("none"));
                    }
                    ToolMode::OmitTools => {}
                }
                if opts.include_stream_usage {
                    obj.insert("stream_options".into(), json!({ "include_usage": true }));
                }
                if opts.send_effort {
                    if let Some(ref eff) = cfg.effort {
                        obj.insert("reasoning_effort".into(), json!(eff));
                    }
                }
                if let Some(ref tier) = cfg.service_tier {
                    obj.insert("service_tier".into(), json!(tier));
                }
            }
            body
        }
        ApiProtocol::OpenAiResponses => {
            let mut input = Vec::with_capacity(messages.len() * 2);
            for (idx, msg) in messages.iter().enumerate() {
                let keep_reasoning = opts.send_active_reasoning && idx >= opts.active_turn_start;
                match msg.get("role").and_then(Value::as_str) {
                    Some("user") => {
                        let wire = if opts.send_images {
                            msg.clone()
                        } else {
                            strip_images_in_value(msg)
                        };
                        input.push(wire);
                    }
                    Some("tool") => {
                        if let Some(call_id) = msg.get("tool_call_id").and_then(Value::as_str) {
                            let out = msg
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            input.push(json!({
                                "type": "function_call_output",
                                "call_id": call_id,
                                "output": out,
                            }));
                        }
                    }
                    Some("assistant") => {
                        if let Some(items) = msg.get("_responses_items").and_then(Value::as_array) {
                            for item in items {
                                let item_type = item.get("type").and_then(Value::as_str);
                                if item_type == Some("reasoning") {
                                    let has_enc = item
                                        .get("encrypted_content")
                                        .and_then(Value::as_str)
                                        .is_some_and(|s| !s.is_empty());
                                    if !keep_reasoning || !has_enc {
                                        continue;
                                    }
                                }
                                input.push(prepare_responses_wire_item(item));
                            }
                        } else if let Some(content) = msg.get("content") {
                            let non_empty = match content {
                                Value::String(s) => !s.is_empty(),
                                Value::Array(arr) => !arr.is_empty(),
                                _ => false,
                            };
                            if non_empty {
                                input.push(json!({
                                    "role": "assistant",
                                    "content": content,
                                }));
                            }
                        }
                    }
                    _ => {}
                }
            }
            let mut body = json!({
                "model": cfg.model,
                "input": input,
                "stream": true,
                "store": false,
            });
            if let Some(obj) = body.as_object_mut() {
                if let Some(sys) = system.filter(|s| !s.trim().is_empty()) {
                    obj.insert("instructions".into(), json!(sys));
                }
                if !opts.omit_max_tokens {
                    if let Some(max_tok) = opts.max_tokens_override.or(cfg.max_tokens) {
                        obj.insert("max_output_tokens".into(), json!(max_tok));
                    }
                }
                match opts.tool_mode {
                    ToolMode::Auto => {
                        obj.insert("tools".into(), openai_responses_tools_schema().clone());
                        obj.insert("tool_choice".into(), json!("auto"));
                    }
                    ToolMode::DisabledKeepSchema => {
                        obj.insert("tools".into(), openai_responses_tools_schema().clone());
                        obj.insert("tool_choice".into(), json!("none"));
                    }
                    ToolMode::OmitTools => {}
                }
                if opts.send_effort {
                    if let Some(ref eff) = cfg.effort {
                        obj.insert("reasoning".into(), json!({ "effort": eff }));
                    }
                }
                if let Some(ref tier) = cfg.service_tier {
                    obj.insert("service_tier".into(), json!(tier));
                }
                if opts.send_encrypted_reasoning {
                    obj.insert("include".into(), json!(["reasoning.encrypted_content"]));
                }
                if let Some(key) = opts.prompt_cache_key.filter(|k| !k.is_empty()) {
                    obj.insert("prompt_cache_key".into(), json!(key));
                }
            }
            body
        }
        ApiProtocol::Anthropic => {
            let mut wire_messages: Vec<Value> = if opts.send_images {
                messages.to_vec()
            } else {
                messages.iter().map(strip_images_in_value).collect()
            };
            apply_anthropic_cache_breakpoint(&mut wire_messages);
            let max_tokens = opts
                .max_tokens_override
                .or(cfg.max_tokens)
                .unwrap_or(super::DEFAULT_ANTHROPIC_MAX_TOKENS);
            let mut body = json!({
                "model": cfg.model,
                "max_tokens": max_tokens,
                "messages": wire_messages,
                "stream": true,
            });
            if let Some(obj) = body.as_object_mut() {
                match opts.tool_mode {
                    ToolMode::Auto => {
                        obj.insert("tools".into(), anthropic_tools_schema().clone());
                    }
                    ToolMode::DisabledKeepSchema => {
                        obj.insert("tools".into(), anthropic_tools_schema().clone());
                        obj.insert("tool_choice".into(), json!({ "type": "none" }));
                    }
                    ToolMode::OmitTools => {}
                }
                if let Some(sys) = system.filter(|s| !s.trim().is_empty()) {
                    obj.insert(
                        "system".into(),
                        json!([{
                            "type": "text",
                            "text": sys,
                            "cache_control": { "type": "ephemeral" },
                        }]),
                    );
                }
                if opts.send_effort {
                    if let Some(ref eff) = cfg.effort {
                        if opts.send_adaptive_thinking {
                            obj.insert("thinking".into(), json!({ "type": "adaptive" }));
                        }
                        obj.insert("output_config".into(), json!({ "effort": eff }));
                    }
                }
            }
            body
        }
    }
}

/// True when any message in `messages` contains a multimodal image block (`image_url` or `image`).
pub(super) fn messages_contain_images(messages: &[Value]) -> bool {
    count_images_in_messages(messages) > 0
}

/// Count inline multimodal image blocks (`image_url` or `image`) across `messages`.
pub(super) fn count_images_in_messages(messages: &[Value]) -> usize {
    messages.iter().map(count_images_in_value).sum()
}

fn count_images_in_value(val: &Value) -> usize {
    match val {
        Value::Object(map) => {
            if matches!(
                map.get("type").and_then(Value::as_str),
                Some("image_url" | "image" | "input_image")
            ) {
                1
            } else {
                map.values().map(count_images_in_value).sum()
            }
        }
        Value::Array(arr) => arr.iter().map(count_images_in_value).sum(),
        _ => 0,
    }
}

/// Evict the oldest inline base64 image blocks in `messages`, keeping at most `keep_newest` most
/// recent images intact. Replaced blocks become compact text pointers so history stays valid and
/// lightweight. Returns the number of image blocks evicted.
pub(super) fn evict_oldest_images_in_messages(
    messages: &mut [Value],
    keep_newest: usize,
    reason: &str,
) -> usize {
    let total = count_images_in_messages(messages);
    if total <= keep_newest {
        return 0;
    }
    let mut to_evict = total - keep_newest;
    let mut evicted = 0usize;
    for msg in messages.iter_mut() {
        if to_evict == 0 {
            break;
        }
        evict_images_in_value(msg, &mut to_evict, &mut evicted, reason);
    }
    evicted
}

fn evict_images_in_value(
    val: &mut Value,
    remaining: &mut usize,
    evicted: &mut usize,
    reason: &str,
) {
    if *remaining == 0 {
        return;
    }
    match val {
        Value::Object(map) => {
            let block_type = map.get("type").and_then(Value::as_str);
            if matches!(block_type, Some("image_url" | "image" | "input_image")) {
                let replacement_type = if block_type == Some("input_image") {
                    "input_text"
                } else {
                    "text"
                };
                *val = json!({
                    "type": replacement_type,
                    "text": reason,
                });
                *remaining -= 1;
                *evicted += 1;
                return;
            }
            for child in map.values_mut() {
                if *remaining == 0 {
                    break;
                }
                evict_images_in_value(child, remaining, evicted, reason);
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                if *remaining == 0 {
                    break;
                }
                evict_images_in_value(item, remaining, evicted, reason);
            }
        }
        _ => {}
    }
}

fn strip_images_in_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let block_type = map.get("type").and_then(Value::as_str);
            if matches!(block_type, Some("image_url" | "image" | "input_image")) {
                let replacement_type = if block_type == Some("input_image") {
                    "input_text"
                } else {
                    "text"
                };
                return json!({
                    "type": replacement_type,
                    "text": "[image omitted: model/endpoint does not support vision]",
                });
            }
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), strip_images_in_value(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(strip_images_in_value).collect()),
        _ => val.clone(),
    }
}

/// Strip connection-scoped item `id` fields from replayed Responses API output items when
/// `store: false`, avoiding upstream connection-affinity errors while keeping `call_id` intact.
fn prepare_responses_wire_item(item: &Value) -> Value {
    let Some(obj) = item.as_object() else {
        return item.clone();
    };
    let strip_id = matches!(
        obj.get("type").and_then(Value::as_str),
        Some("message" | "reasoning" | "function_call")
    );
    if !strip_id || !obj.contains_key("id") {
        return item.clone();
    }
    let mut out = obj.clone();
    out.remove("id");
    Value::Object(out)
}

/// Prepare one OpenAI history message for the wire: normalize `content: null` on tool-call
/// assistant messages to `""` and strip `reasoning_content` on completed prior turns.
fn prepare_openai_wire_message(msg: &Value, keep_reasoning: bool) -> Value {
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return msg.clone();
    }
    let Some(obj) = msg.as_object() else {
        return msg.clone();
    };
    let mut out = obj.clone();
    if out.get("content").is_some_and(Value::is_null) {
        out.insert("content".into(), json!(""));
    }
    if !keep_reasoning {
        out.remove("reasoning_content");
        out.remove("reasoning");
        out.remove("reasoning_details");
    }
    Value::Object(out)
}

/// Append a user message in protocol-native format, merging consecutive `user` messages on
/// Anthropic so strict `user`/`assistant` alternation is never broken (and avoiding empty text
/// blocks which Anthropic rejects with HTTP 400).
///
/// Returns exact [`SteerUndo`] so uncommitted live steers can be rolled back losslessly without
/// ever deleting a merged root prompt or prior `tool_result` blocks.
pub(super) fn push_user_message(
    protocol: ApiProtocol,
    messages: &mut Vec<Value>,
    text: &str,
) -> SteerUndo {
    match protocol {
        ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
            messages.push(json!({ "role": "user", "content": text }));
            SteerUndo::PushedMessage
        }
        ApiProtocol::Anthropic => {
            let safe_text = if text.is_empty() { "(empty)" } else { text };
            if let Some(last) = messages.last_mut() {
                if last.get("role").and_then(Value::as_str) == Some("user") {
                    if let Some(blocks) = last.get_mut("content").and_then(Value::as_array_mut) {
                        blocks.push(json!({ "type": "text", "text": safe_text }));
                        return SteerUndo::AppendedBlock;
                    }
                }
            }
            messages.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": safe_text }],
            }));
            SteerUndo::PushedMessage
        }
    }
}

/// Append tool results (including multimodal image attachments and optional steer/note) to `messages`.
/// Returns `Some(SteerUndo)` if `steer` was appended so it can be rolled back if unapplied.
pub(super) fn append_tool_results(
    protocol: ApiProtocol,
    messages: &mut Vec<Value>,
    calls: &[ToolCall],
    outputs: Vec<ToolOutput>,
    steer: Option<String>,
    note: Option<String>,
) -> Option<SteerUndo> {
    match protocol {
        ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
            let mut images = Vec::new();
            for (call, output) in calls.iter().zip(outputs) {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": output.text,
                }));
                if let Some(img) = output.image {
                    images.push(img);
                }
            }
            if !images.is_empty() {
                let labels = images
                    .iter()
                    .map(|img| img.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let header = match note {
                    Some(n) => format!("[harness] attached image(s): {labels}\n{n}"),
                    None => format!("[harness] attached image(s): {labels}"),
                };
                let mut parts = Vec::with_capacity(images.len() + 1);
                if protocol == ApiProtocol::OpenAiResponses {
                    parts.push(json!({ "type": "input_text", "text": header }));
                    for img in images {
                        parts.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:{};base64,{}", img.media_type, img.data_b64),
                        }));
                    }
                } else {
                    parts.push(json!({ "type": "text", "text": header }));
                    for img in images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", img.media_type, img.data_b64),
                            }
                        }));
                    }
                }
                messages.push(json!({ "role": "user", "content": parts }));
            } else if let Some(n) = note {
                messages.push(json!({ "role": "user", "content": n }));
            }
            if let Some(s) = steer.filter(|s| !s.is_empty()) {
                messages.push(json!({ "role": "user", "content": s }));
                return Some(SteerUndo::PushedMessage);
            }
            None
        }
        ApiProtocol::Anthropic => {
            let mut result_blocks: Vec<Value> = calls
                .iter()
                .zip(outputs)
                .map(|(call, output)| {
                    let content = match output.image {
                        Some(img) => json!([
                            { "type": "text", "text": if output.text.is_empty() { "(image)" } else { &output.text } },
                            {
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": img.media_type,
                                    "data": img.data_b64,
                                }
                            }
                        ]),
                        None => Value::String(output.text),
                    };
                    let mut block = json!({
                        "type": "tool_result",
                        "tool_use_id": call.id,
                        "content": content,
                    });
                    if output.is_error {
                        if let Some(map) = block.as_object_mut() {
                            map.insert("is_error".into(), json!(true));
                        }
                    }
                    block
                })
                .collect();
            if let Some(n) = note.filter(|s| !s.is_empty()) {
                result_blocks.push(json!({ "type": "text", "text": n }));
            }
            let mut undo = None;
            if let Some(s) = steer.filter(|s| !s.is_empty()) {
                result_blocks.push(json!({ "type": "text", "text": s }));
                undo = Some(SteerUndo::AppendedBlock);
            }
            messages.push(json!({
                "role": "user",
                "content": result_blocks,
            }));
            undo
        }
    }
}

/// Append a steer or harness notice when no tool results are being attached (e.g. at step entry).
pub(super) fn append_steer_message(
    protocol: ApiProtocol,
    messages: &mut Vec<Value>,
    steer: &str,
) -> Option<SteerUndo> {
    if steer.is_empty() {
        return None;
    }
    Some(push_user_message(protocol, messages, steer))
}

/// Roll back uncommitted steer edits in exact reverse order without touching root or prior tool blocks.
pub(super) fn rollback_steer_edits(messages: &mut Vec<Value>, undo_stack: &mut Vec<SteerUndo>) {
    while let Some(op) = undo_stack.pop() {
        match op {
            SteerUndo::PushedMessage => {
                messages.pop();
            }
            SteerUndo::AppendedBlock => {
                if let Some(last) = messages.last_mut() {
                    if let Some(blocks) = last.get_mut("content").and_then(Value::as_array_mut) {
                        blocks.pop();
                    }
                }
            }
        }
    }
}

fn validate_served_model(model: &str, content_bytes: &mut usize, label: &str) -> Result<String> {
    if model.len() > MAX_SERVED_MODEL_BYTES {
        return Err(Error::invalid_input(format!(
            "{label} model metadata exceeded safety limit ({} > {MAX_SERVED_MODEL_BYTES} bytes)",
            model.len()
        )));
    }
    charge_content(content_bytes, model.len(), label)?;
    Ok(model.to_string())
}

/// Attach an ephemeral prompt-cache breakpoint in-place to the last block of the latest user
/// message so Anthropic caches the full growing multi-turn & tool-loop prefix with zero extra copy.
pub(super) fn apply_anthropic_cache_breakpoint(messages: &mut [Value]) {
    for msg in messages.iter_mut().rev() {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) {
            if let Some(last_obj) = blocks.last_mut().and_then(Value::as_object_mut) {
                last_obj.insert("cache_control".into(), json!({ "type": "ephemeral" }));
                break;
            }
        }
    }
}

#[cfg(test)]
pub(super) fn with_anthropic_cache_breakpoint(messages: &[Value]) -> Vec<Value> {
    let mut out = messages.to_vec();
    apply_anthropic_cache_breakpoint(&mut out);
    out
}

/// Dispatch response parsing to the configured wire protocol.
pub(super) fn read_step_response(
    protocol: ApiProtocol,
    resp: ureq::Response,
    on_delta: Option<StreamCallback<'_>>,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
    watchdog_cfg: StreamWatchdogConfig,
) -> Result<StepOutput> {
    match protocol {
        ApiProtocol::OpenAi => read_openai_response(resp, on_delta, abort_check, watchdog_cfg),
        ApiProtocol::OpenAiResponses => {
            read_openai_responses_response(resp, on_delta, abort_check, watchdog_cfg)
        }
        ApiProtocol::Anthropic => {
            read_anthropic_response(resp, on_delta, abort_check, watchdog_cfg)
        }
    }
}

fn is_sse_response(resp: &ureq::Response) -> bool {
    resp.content_type()
        .to_ascii_lowercase()
        .contains("text/event-stream")
}

/// Parsed Server-Sent Event frame (WHATWG SSE spec).
struct SseEvent {
    event: Option<String>,
    data: String,
}

/// Bounded WHATWG-compliant SSE frame reader supporting `\r\n`, `\n`, bare `\r`, comments,
/// `event:` fields, multi-line `data:` concatenation, and total raw wire-byte accounting.
struct SseReader<R: Read> {
    reader: BufReader<R>,
    line_buf: Vec<u8>,
    wire_bytes: usize,
    proto: &'static str,
}

impl<R: Read> SseReader<R> {
    fn new(inner: R, proto: &'static str) -> Self {
        Self {
            reader: BufReader::with_capacity(16 * 1024, inner),
            line_buf: Vec::with_capacity(512),
            wire_bytes: 0,
            proto,
        }
    }

    fn charge_wire(&mut self, n: usize) -> Result<()> {
        self.wire_bytes = self.wire_bytes.saturating_add(n);
        if self.wire_bytes > MAX_SSE_WIRE_BYTES {
            return Err(Error::invalid_input(format!(
                "{} SSE step wire stream exceeded {} MiB safety limit",
                self.proto,
                MAX_SSE_WIRE_BYTES / (1024 * 1024)
            )));
        }
        Ok(())
    }

    /// Read one physical line terminated by `\n`, `\r\n`, or bare `\r` up to `MAX_SSE_LINE_BYTES`,
    /// charging EVERY consumed socket byte (including comments, event headers, and delimiters)
    /// against `MAX_SSE_WIRE_BYTES`. Returns `Ok(None)` on clean EOF.
    fn read_line(
        &mut self,
        abort_check: &dyn Fn() -> Option<StreamAbort>,
    ) -> Result<Option<String>> {
        self.line_buf.clear();
        loop {
            let available = self
                .reader
                .fill_buf()
                .map_err(|err| map_stream_io_err("reading SSE stream", err, abort_check))?;
            if available.is_empty() {
                if self.line_buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n' || b == b'\r') {
                let delim = available[pos];
                let take = pos;
                let consumed = pos + 1;
                if self.line_buf.len() + take > MAX_SSE_LINE_BYTES {
                    return Err(Error::invalid_input(
                        "SSE line exceeded maximum allowed size",
                    ));
                }
                self.line_buf.extend_from_slice(&available[..take]);
                self.reader.consume(consumed);
                self.charge_wire(consumed)?;
                if delim == b'\r' {
                    // Consume paired '\n' of a CRLF sequence if immediately buffered/available.
                    if let Ok(next) = self.reader.fill_buf() {
                        if next.first() == Some(&b'\n') {
                            self.reader.consume(1);
                            self.charge_wire(1)?;
                        }
                    }
                }
                break;
            }
            let avail_len = available.len();
            if self.line_buf.len() + avail_len > MAX_SSE_LINE_BYTES {
                return Err(Error::invalid_input(
                    "SSE line exceeded maximum allowed size",
                ));
            }
            self.line_buf.extend_from_slice(available);
            self.reader.consume(avail_len);
            self.charge_wire(avail_len)?;
        }
        Ok(Some(String::from_utf8_lossy(&self.line_buf).into_owned()))
    }

    /// Read the next complete SSE event. Returns `Ok(None)` at clean EOF, or aborts promptly on
    /// keep-alive comment frames if `abort_check` fires.
    fn next_event(
        &mut self,
        abort_check: &dyn Fn() -> Option<StreamAbort>,
    ) -> Result<Option<SseEvent>> {
        let mut event_name: Option<String> = None;
        let mut data_lines: Vec<String> = Vec::new();
        let mut event_bytes = 0usize;
        while let Some(line) = self.read_line(abort_check)? {
            if let Some(reason) = abort_check() {
                return Err(stream_abort_error(reason));
            }
            if line.is_empty() {
                if !data_lines.is_empty() {
                    return Ok(Some(SseEvent {
                        event: event_name,
                        data: data_lines.join("\n"),
                    }));
                }
                event_name = None;
                event_bytes = 0;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, raw_val) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line.as_str(), ""),
            };
            match field {
                "event" => event_name = Some(raw_val.to_string()),
                "data" => {
                    event_bytes = event_bytes.saturating_add(raw_val.len() + 1);
                    if event_bytes > MAX_SSE_EVENT_BYTES {
                        return Err(Error::invalid_input(
                            "SSE event exceeded maximum allowed size",
                        ));
                    }
                    if data_lines.len() >= MAX_SSE_EVENT_LINES {
                        return Err(Error::invalid_input(
                            "SSE event line count exceeded safety limit",
                        ));
                    }
                    data_lines.push(raw_val.to_string());
                }
                _ => {}
            }
        }
        if !data_lines.is_empty() {
            Ok(Some(SseEvent {
                event: event_name,
                data: data_lines.join("\n"),
            }))
        } else {
            Ok(None)
        }
    }

    /// Drain up to `MAX_TRAILING_DRAIN_BYTES` / `MAX_TRAILING_DRAIN_TIME` until EOF so
    /// `ureq::PoolReturnRead` observes `Ok(0)` and returns the keep-alive connection to the pool.
    fn drain_to_eof_for_keepalive(&mut self) {
        let deadline = Instant::now() + MAX_TRAILING_DRAIN_TIME;
        let mut drained = 0usize;
        let mut scratch = [0u8; 512];
        while drained < MAX_TRAILING_DRAIN_BYTES && Instant::now() < deadline {
            match self.reader.read(&mut scratch) {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    }
}

fn stream_abort_error(reason: StreamAbort) -> Error {
    match reason {
        StreamAbort::Cancel => Error::cancelled("turn cancelled during SSE stream"),
        StreamAbort::Deadline => Error::timeout("turn deadline reached during SSE stream"),
        StreamAbort::Stalled(detail) => Error::timeout(detail),
    }
}

/// Classify a blocking HTTP/SSE body read error cleanly: honor explicit cancel/turn-deadline
/// aborts first, map socket timeouts to `ErrorKind::Timeout` (never `ErrorKind::Io`), and preserve
/// other transport failures as `ErrorKind::Io`.
fn map_stream_io_err(
    context: &str,
    err: std::io::Error,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
) -> Error {
    if let Some(reason) = abort_check() {
        return stream_abort_error(reason);
    }
    if matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        return Error::timeout(format!("{context}: {err}"));
    }
    Error::io(context, err)
}

fn parse_tool_json_args(raw: &str) -> (Value, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (json!({}), None);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v @ Value::Object(_)) => (v, None),
        Ok(other) => (
            json!({}),
            Some(format!(
                "expected JSON object, got {}",
                truncate_chars(&other.to_string(), 120)
            )),
        ),
        Err(err) => (json!({}), Some(err.to_string())),
    }
}

fn build_openai_assistant_message(text: &str, reasoning: &str, tool_calls: &[ToolCall]) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("role".into(), json!("assistant"));
    obj.insert("content".into(), json!(text));
    if !reasoning.is_empty() {
        obj.insert("reasoning_content".into(), json!(reasoning));
    }
    if !tool_calls.is_empty() {
        let raw_tool_calls: Vec<Value> = tool_calls
            .iter()
            .map(|c| {
                // Keep stored function arguments valid JSON so strict OpenAI-compatible endpoints
                // do not reject subsequent steps after a malformed-JSON tool error recovery.
                let safe_args = if c.parse_error.is_some() {
                    "{}"
                } else {
                    c.raw_arguments.as_str()
                };
                let mut tc_obj = serde_json::Map::new();
                tc_obj.insert("id".into(), json!(c.id));
                tc_obj.insert("type".into(), json!("function"));
                tc_obj.insert(
                    "function".into(),
                    json!({
                        "name": c.name,
                        "arguments": safe_args,
                    }),
                );
                if let Some(ec) = &c.extra_content {
                    tc_obj.insert("extra_content".into(), ec.clone());
                }
                Value::Object(tc_obj)
            })
            .collect();
        obj.insert("tool_calls".into(), Value::Array(raw_tool_calls));
    }
    Value::Object(obj)
}

fn charge_content(content_bytes: &mut usize, add: usize, proto: &str) -> Result<()> {
    *content_bytes = content_bytes.saturating_add(add);
    if *content_bytes > MAX_SSE_CONTENT_BYTES {
        return Err(Error::invalid_input(format!(
            "{proto} SSE step payload exceeded {} MiB safety limit",
            MAX_SSE_CONTENT_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Read a non-SSE JSON response body up to `MAX_SSE_CONTENT_BYTES`, returning a terminal
/// `InvalidInput` error on oversize (never retried as transport I/O) and verifying `abort_check`
/// both during and immediately after reading so past-deadline replies never sneak through.
fn read_bounded_json_body(
    resp: ureq::Response,
    proto: &str,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
) -> Result<String> {
    if let Some(reason) = abort_check() {
        return Err(stream_abort_error(reason));
    }
    let mut reader = resp.into_reader();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(reason) = abort_check() {
                    return Err(stream_abort_error(reason));
                }
                if buf.len().saturating_add(n) > MAX_SSE_CONTENT_BYTES {
                    return Err(Error::invalid_input(format!(
                        "{proto} JSON response exceeded {} MiB safety limit",
                        MAX_SSE_CONTENT_BYTES / (1024 * 1024)
                    )));
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(err) => {
                return Err(map_stream_io_err(
                    &format!("reading {proto} JSON response"),
                    err,
                    abort_check,
                ));
            }
        }
    }
    if let Some(reason) = abort_check() {
        return Err(stream_abort_error(reason));
    }
    String::from_utf8(buf).map_err(|err| {
        Error::invalid_input(format!("{proto} JSON response was not valid UTF-8: {err}"))
    })
}

/// Strip all tool-call / `tool_use` entries from an assistant message so a `max_tokens`-truncated
/// tool batch never persists orphaned calls without matching tool results in session history.
pub(super) fn strip_tool_calls_from_assistant_message(
    protocol: ApiProtocol,
    assistant_msg: &Value,
    text: &str,
    reasoning: &str,
) -> Option<Value> {
    match protocol {
        ApiProtocol::OpenAi => {
            if text.is_empty() {
                None
            } else {
                Some(build_openai_assistant_message(text, reasoning, &[]))
            }
        }
        ApiProtocol::OpenAiResponses => {
            let filtered: Vec<Value> = assistant_msg
                .get("_responses_items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|it| {
                            it.get("type").and_then(Value::as_str) != Some("function_call")
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let has_message = filtered
                .iter()
                .any(|it| it.get("type").and_then(Value::as_str) == Some("message"));
            if has_message {
                Some(json!({
                    "role": "assistant",
                    "content": text,
                    "_responses_items": filtered,
                }))
            } else if !text.is_empty() {
                Some(json!({
                    "role": "assistant",
                    "content": text,
                }))
            } else {
                None
            }
        }
        ApiProtocol::Anthropic => {
            let mut filtered: Vec<Value> = assistant_msg
                .get("content")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b.get("type").and_then(Value::as_str) != Some("tool_use"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let has_text_block = filtered
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("text"));
            if !has_text_block && !text.is_empty() {
                filtered.push(json!({ "type": "text", "text": text }));
            }
            if filtered.is_empty() {
                None
            } else {
                Some(json!({ "role": "assistant", "content": filtered }))
            }
        }
    }
}

fn classify_openai_stop(
    saw_done: bool,
    finish_reason: Option<&str>,
    refused: bool,
    has_tools: bool,
) -> StopReason {
    if refused || finish_reason == Some("content_filter") {
        return StopReason::Refusal;
    }
    if finish_reason == Some("length") {
        return StopReason::MaxTokens;
    }
    if !saw_done && finish_reason.is_none() {
        return StopReason::PrematureEof;
    }
    if has_tools || finish_reason == Some("tool_calls") {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    }
}

/// Read an OpenAI Chat Completions SSE stream (or fall back cleanly to JSON).
fn read_openai_response(
    resp: ureq::Response,
    on_delta: Option<StreamCallback<'_>>,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
    watchdog_cfg: StreamWatchdogConfig,
) -> Result<StepOutput> {
    if !is_sse_response(&resp) {
        let text = read_bounded_json_body(resp, "OpenAI", abort_check)?;
        let val: Value = serde_json::from_str(&text)?;
        return parse_openai_json(&val, on_delta);
    }

    let watchdog = StreamWatchdog::new(watchdog_cfg);
    let combined_abort = || abort_check().or_else(|| watchdog.check());
    let mut sse = SseReader::new(resp.into_reader(), "OpenAI");
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut served_model: Option<String> = None;
    let mut usage = StepUsage {
        accounting: TokenAccounting::Inclusive,
        ..StepUsage::default()
    };
    let mut finish_reason: Option<String> = None;
    let mut saw_done = false;
    let mut refused = false;
    // Map tool call stream index -> accumulated id, name, arguments, and provider extra_content.
    let mut tc_acc: BTreeMap<usize, OpenAiToolCallAcc> = BTreeMap::new();
    let mut last_tc_idx: Option<usize> = None;
    let mut content_bytes: usize = 0;

    loop {
        if let Some(reason) = combined_abort() {
            return Err(stream_abort_error(reason));
        }
        let Some(ev) = sse.next_event(&combined_abort)? else {
            break;
        };
        let data = ev.data.trim();
        if data.is_empty() {
            continue;
        }
        if ev.event.as_deref() == Some("error") {
            return Err(Error::msg(format!(
                "OpenAI stream error: {}",
                truncate_chars(data, 320)
            )));
        }
        if data == "[DONE]" {
            saw_done = true;
            // Drain chunked terminator / remaining zero-length EOF so ureq reuses the TCP+TLS socket!
            sse.drain_to_eof_for_keepalive();
            break;
        }
        let chunk = serde_json::from_str::<Value>(data).map_err(|err| {
            Error::json(
                format!(
                    "malformed OpenAI SSE JSON frame: {}",
                    truncate_chars(data, 160)
                ),
                err,
            )
        })?;
        if let Some(err) = chunk.get("error") {
            return Err(Error::msg(format!(
                "OpenAI stream error: {}",
                truncate_chars(&err.to_string(), 320)
            )));
        }
        if served_model.is_none() {
            if let Some(m) = chunk.get("model").and_then(Value::as_str) {
                served_model = Some(validate_served_model(m, &mut content_bytes, "OpenAI")?);
            }
        }
        if let Some(u) = chunk.get("usage").filter(|v| v.is_object()) {
            usage.merge_openai(u);
        }
        let Some(choice) = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        else {
            continue;
        };
        if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
            if !fr.is_empty() {
                finish_reason = Some(fr.to_string());
            }
        }

        if let Some(delta) = choice.get("delta") {
            if delta
                .get("refusal")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                refused = true;
            }
            if let Some(rc) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
            {
                if !rc.is_empty() {
                    watchdog.note_progress();
                    charge_content(&mut content_bytes, rc.len(), "OpenAI")?;
                    reasoning.push_str(rc);
                }
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                if !tcs.is_empty() {
                    watchdog.note_actionable();
                }
                for tc in tcs {
                    let has_new_id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    let idx = match tc.get("index").and_then(Value::as_u64) {
                        Some(n) => n as usize,
                        None if has_new_id => tc_acc.keys().next_back().map_or(0, |k| k + 1),
                        None => last_tc_idx.unwrap_or(0),
                    };
                    if !tc_acc.contains_key(&idx) && tc_acc.len() >= MAX_SSE_TOOL_CALLS {
                        return Err(Error::invalid_input(
                            "OpenAI SSE tool call count exceeded safety limit",
                        ));
                    }
                    last_tc_idx = Some(idx);
                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            charge_content(&mut content_bytes, id.len(), "OpenAI")?;
                        }
                    }
                    let entry = tc_acc.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            entry.id = id.to_string();
                        }
                    }
                    if let Some(ec) = tc.get("extra_content").filter(|v| !v.is_null()) {
                        let ec_bytes = serde_json::to_string(ec).map_or(0, |s| s.len());
                        charge_content(&mut content_bytes, ec_bytes, "OpenAI")?;
                        entry.extra_content = Some(ec.clone());
                    }
                    if let Some(func) = tc.get("function") {
                        if let Some(name) = func.get("name").and_then(Value::as_str) {
                            charge_content(&mut content_bytes, name.len(), "OpenAI")?;
                            entry.name.push_str(name);
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            charge_content(&mut content_bytes, args.len(), "OpenAI")?;
                            entry.raw_args.push_str(args);
                        }
                    }
                }
            }

            if let Some(piece) = delta.get("content").and_then(Value::as_str) {
                if !piece.is_empty() {
                    watchdog.note_actionable();
                    charge_content(&mut content_bytes, piece.len(), "OpenAI")?;
                    text.push_str(piece);
                    if tc_acc.is_empty() {
                        if let Some(cb) = on_delta {
                            cb(&text);
                        }
                    }
                }
            }
        }
    }
    if let Some(reason) = abort_check() {
        return Err(stream_abort_error(reason));
    }

    let tool_calls: Vec<ToolCall> = tc_acc
        .into_iter()
        .filter(|(_, acc)| !acc.name.is_empty())
        .map(|(idx, acc)| {
            let (input, parse_error) = parse_tool_json_args(&acc.raw_args);
            ToolCall {
                id: if acc.id.is_empty() {
                    format!("call_{}_{idx}", crate::store::next_seq())
                } else {
                    acc.id
                },
                name: acc.name,
                raw_arguments: acc.raw_args,
                input,
                parse_error,
                extra_content: acc.extra_content,
            }
        })
        .collect();

    let stop_reason = classify_openai_stop(
        saw_done,
        finish_reason.as_deref(),
        refused,
        !tool_calls.is_empty(),
    );
    let has_assistant_content = !text.is_empty() || !tool_calls.is_empty();
    let assistant_message = build_openai_assistant_message(&text, &reasoning, &tool_calls);

    Ok(StepOutput {
        text,
        thinking: reasoning,
        tool_calls,
        assistant_message,
        has_assistant_content,
        served_model,
        usage,
        stop_reason,
    })
}

fn parse_openai_json(resp: &Value, on_delta: Option<StreamCallback<'_>>) -> Result<StepOutput> {
    if let Some(err) = resp.get("error") {
        return Err(Error::msg(format!(
            "OpenAI error: {}",
            truncate_chars(&err.to_string(), 320)
        )));
    }
    let mut content_bytes: usize = 0;
    let served_model = match resp.get("model").and_then(Value::as_str) {
        Some(m) => Some(validate_served_model(m, &mut content_bytes, "OpenAI")?),
        None => None,
    };
    let choice = resp
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| {
            Error::msg(format!(
                "missing choices[0] in OpenAI response: {}",
                truncate_chars(&resp.to_string(), 260)
            ))
        })?;
    let msg = choice.get("message").ok_or_else(|| {
        Error::msg(format!(
            "missing choices[0].message in OpenAI response: {}",
            truncate_chars(&resp.to_string(), 260)
        ))
    })?;
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str);
    let refused = msg
        .get("refusal")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let text = extract_openai_text(msg.get("content"));
    let reasoning = msg
        .get("reasoning_content")
        .or_else(|| msg.get("reasoning"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tool_calls = parse_openai_tool_calls(msg.get("tool_calls"));
    if tool_calls.len() > MAX_SSE_TOOL_CALLS {
        return Err(Error::invalid_input(
            "OpenAI JSON tool call count exceeded safety limit",
        ));
    }
    if tool_calls.is_empty() && !text.is_empty() {
        if let Some(cb) = on_delta {
            cb(&text);
        }
    }
    let mut usage = StepUsage {
        accounting: TokenAccounting::Inclusive,
        ..StepUsage::default()
    };
    if let Some(u) = resp.get("usage").filter(|v| v.is_object()) {
        usage.merge_openai(u);
    }
    let stop_reason = classify_openai_stop(true, finish_reason, refused, !tool_calls.is_empty());
    let has_assistant_content = !text.is_empty() || !tool_calls.is_empty();
    let assistant_message = build_openai_assistant_message(&text, &reasoning, &tool_calls);
    Ok(StepOutput {
        text,
        thinking: reasoning,
        tool_calls,
        assistant_message,
        has_assistant_content,
        served_model,
        usage,
        stop_reason,
    })
}

/// Read an OpenAI Responses API SSE stream (or fall back cleanly to non-streaming JSON).
fn read_openai_responses_response(
    resp: ureq::Response,
    on_delta: Option<StreamCallback<'_>>,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
    watchdog_cfg: StreamWatchdogConfig,
) -> Result<StepOutput> {
    if !is_sse_response(&resp) {
        let text = read_bounded_json_body(resp, "OpenAI Responses", abort_check)?;
        let val: Value = serde_json::from_str(&text)?;
        return parse_openai_responses_json(&val, on_delta);
    }

    let watchdog = StreamWatchdog::new(watchdog_cfg);
    let combined_abort = || abort_check().or_else(|| watchdog.check());
    let mut sse = SseReader::new(resp.into_reader(), "OpenAI Responses");
    let mut streamed_text = String::new();
    let mut served_model: Option<String> = None;
    let mut done_items: BTreeMap<usize, Value> = BTreeMap::new();
    let mut final_response: Option<Value> = None;
    let mut saw_tool = false;
    let mut saw_terminal = false;
    let mut refused = false;
    let mut content_bytes: usize = 0;

    loop {
        if let Some(reason) = combined_abort() {
            return Err(stream_abort_error(reason));
        }
        let Some(frame) = sse.next_event(&combined_abort)? else {
            break;
        };
        let data = frame.data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            sse.drain_to_eof_for_keepalive();
            break;
        }
        let ev = match serde_json::from_str::<Value>(data) {
            Ok(v) => v,
            Err(err) => {
                if frame.event.as_deref() == Some("error") {
                    return Err(Error::msg(format!(
                        "OpenAI Responses stream error: {}",
                        truncate_chars(data, 320)
                    )));
                }
                return Err(Error::json(
                    format!(
                        "malformed OpenAI Responses SSE JSON frame: {}",
                        truncate_chars(data, 160)
                    ),
                    err,
                ));
            }
        };
        let ev_type = ev
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref());
        match ev_type {
            Some("error") => {
                let detail = ev.get("error").unwrap_or(&ev).to_string();
                return Err(Error::msg(format!(
                    "OpenAI Responses stream error: {}",
                    truncate_chars(&detail, 320)
                )));
            }
            Some("response.failed") => {
                let detail = ev
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .unwrap_or(&ev)
                    .to_string();
                return Err(Error::msg(format!(
                    "OpenAI Responses stream failed: {}",
                    truncate_chars(&detail, 320)
                )));
            }
            Some("response.created" | "response.in_progress") => {
                if served_model.is_none() {
                    if let Some(m) = ev
                        .get("response")
                        .and_then(|r| r.get("model"))
                        .and_then(Value::as_str)
                    {
                        served_model = Some(validate_served_model(
                            m,
                            &mut content_bytes,
                            "OpenAI Responses",
                        )?);
                    }
                }
            }
            Some("response.output_item.added") => {
                match ev
                    .get("item")
                    .and_then(|it| it.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("function_call") => {
                        saw_tool = true;
                        watchdog.note_actionable();
                    }
                    Some("message") => {
                        watchdog.note_actionable();
                    }
                    Some("reasoning") => {
                        watchdog.note_progress();
                    }
                    _ => {}
                }
            }
            Some(
                "response.function_call_arguments.delta" | "response.function_call_arguments.done",
            ) => {
                watchdog.note_actionable();
            }
            Some(
                "response.reasoning_summary_text.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_part.added",
            ) => {
                watchdog.note_progress();
            }
            Some("response.output_text.delta") => {
                if let Some(piece) = ev.get("delta").and_then(Value::as_str) {
                    if !piece.is_empty() {
                        watchdog.note_actionable();
                        charge_content(&mut content_bytes, piece.len(), "OpenAI Responses")?;
                        streamed_text.push_str(piece);
                        if !saw_tool {
                            if let Some(cb) = on_delta {
                                cb(&streamed_text);
                            }
                        }
                    }
                }
            }
            Some("response.refusal.delta" | "response.refusal.done") => {
                watchdog.note_actionable();
                refused = true;
            }
            Some("response.output_item.done") => {
                if let Some(item) = ev.get("item").filter(|v| v.is_object()) {
                    let idx = ev
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .map_or_else(|| done_items.len(), |n| n as usize);
                    if !done_items.contains_key(&idx) && done_items.len() >= MAX_SSE_BLOCKS {
                        return Err(Error::invalid_input(
                            "OpenAI Responses SSE output item count exceeded safety limit",
                        ));
                    }
                    match item.get("type").and_then(Value::as_str) {
                        Some("function_call") => {
                            saw_tool = true;
                            watchdog.note_actionable();
                        }
                        Some("message") => watchdog.note_actionable(),
                        _ => watchdog.note_progress(),
                    }
                    done_items.insert(idx, item.clone());
                }
            }
            Some("response.completed" | "response.incomplete") => {
                saw_terminal = true;
                final_response = ev.get("response").cloned();
                sse.drain_to_eof_for_keepalive();
                break;
            }
            _ => {}
        }
    }
    if let Some(reason) = abort_check() {
        return Err(stream_abort_error(reason));
    }

    finalize_openai_responses_object(
        final_response.as_ref(),
        done_items.into_values().collect(),
        saw_terminal,
        refused,
        streamed_text,
        served_model,
        content_bytes,
        on_delta,
    )
}

fn parse_openai_responses_json(
    resp: &Value,
    on_delta: Option<StreamCallback<'_>>,
) -> Result<StepOutput> {
    if let Some(err) = resp.get("error").filter(|v| !v.is_null()) {
        return Err(Error::msg(format!(
            "OpenAI Responses error: {}",
            truncate_chars(&err.to_string(), 320)
        )));
    }
    let status = resp.get("status").and_then(Value::as_str);
    let saw_terminal = matches!(status, Some("completed" | "incomplete"));
    if !saw_terminal && resp.get("output").and_then(Value::as_array).is_none() {
        return Err(Error::msg(format!(
            "missing output array in OpenAI Responses object: {}",
            truncate_chars(&resp.to_string(), 260)
        )));
    }
    finalize_openai_responses_object(
        Some(resp),
        Vec::new(),
        saw_terminal || resp.get("output").is_some(),
        false,
        String::new(),
        None,
        0,
        on_delta,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_openai_responses_object(
    resp_obj: Option<&Value>,
    fallback_items: Vec<Value>,
    saw_terminal: bool,
    mut refused: bool,
    streamed_text: String,
    mut served_model: Option<String>,
    mut content_bytes: usize,
    on_delta: Option<StreamCallback<'_>>,
) -> Result<StepOutput> {
    if let Some(r) = resp_obj {
        if let Some(err) = r.get("error").filter(|v| !v.is_null()) {
            return Err(Error::msg(format!(
                "OpenAI Responses error: {}",
                truncate_chars(&err.to_string(), 320)
            )));
        }
        if r.get("status").and_then(Value::as_str) == Some("failed") {
            return Err(Error::msg(format!(
                "OpenAI Responses failed: {}",
                truncate_chars(&r.to_string(), 320)
            )));
        }
        if served_model.is_none() {
            if let Some(m) = r.get("model").and_then(Value::as_str) {
                served_model = Some(validate_served_model(
                    m,
                    &mut content_bytes,
                    "OpenAI Responses",
                )?);
            }
        }
    }

    let mut usage = StepUsage {
        accounting: TokenAccounting::Inclusive,
        ..StepUsage::default()
    };
    if let Some(u) = resp_obj
        .and_then(|r| r.get("usage"))
        .filter(|v| v.is_object())
    {
        usage.merge_openai(u);
    }

    let raw_output: &[Value] = match resp_obj
        .and_then(|r| r.get("output"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        Some(arr) => arr.as_slice(),
        None => fallback_items.as_slice(),
    };
    if raw_output.len() > MAX_SSE_BLOCKS {
        return Err(Error::invalid_input(
            "OpenAI Responses output item count exceeded safety limit",
        ));
    }

    let mut text_parts: Vec<String> = Vec::new();
    let mut refusal_parts: Vec<String> = Vec::new();
    let mut thinking_parts: Vec<String> = Vec::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut stored_items: Vec<Value> = Vec::new();

    for (idx, item) in raw_output.iter().enumerate() {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                let mut had_part = false;
                if let Some(parts) = item.get("content").and_then(Value::as_array) {
                    for part in parts {
                        match part.get("type").and_then(Value::as_str) {
                            Some("output_text" | "text") => {
                                if let Some(t) = part.get("text").and_then(Value::as_str) {
                                    if !t.is_empty() {
                                        charge_content(
                                            &mut content_bytes,
                                            t.len(),
                                            "OpenAI Responses",
                                        )?;
                                        text_parts.push(t.to_string());
                                        had_part = true;
                                    }
                                }
                            }
                            Some("refusal") => {
                                refused = true;
                                if let Some(r) = part.get("refusal").and_then(Value::as_str) {
                                    if !r.is_empty() {
                                        charge_content(
                                            &mut content_bytes,
                                            r.len(),
                                            "OpenAI Responses",
                                        )?;
                                        refusal_parts.push(r.to_string());
                                        had_part = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if had_part {
                    stored_items.push(item.clone());
                }
            }
            Some("reasoning") => {
                if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                    for s in summary {
                        if let Some(t) = s.get("text").and_then(Value::as_str) {
                            if !t.is_empty() {
                                charge_content(&mut content_bytes, t.len(), "OpenAI Responses")?;
                                thinking_parts.push(t.to_string());
                            }
                        }
                    }
                }
                if let Some(content) = item.get("content").and_then(Value::as_array) {
                    for c in content {
                        if let Some(t) = c.get("text").and_then(Value::as_str) {
                            if !t.is_empty() {
                                charge_content(&mut content_bytes, t.len(), "OpenAI Responses")?;
                                thinking_parts.push(t.to_string());
                            }
                        }
                    }
                }
                if let Some(enc) = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    charge_content(&mut content_bytes, enc.len(), "OpenAI Responses")?;
                    stored_items.push(item.clone());
                }
            }
            Some("function_call") => {
                let Some(name) = item
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                else {
                    continue;
                };
                if tool_calls.len() >= MAX_SSE_TOOL_CALLS {
                    return Err(Error::invalid_input(
                        "OpenAI Responses tool call count exceeded safety limit",
                    ));
                }
                let call_id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{}_{idx}", crate::store::next_seq()));
                let (raw_arguments, input, parse_error) = match item.get("arguments") {
                    Some(Value::String(s)) => {
                        let (parsed, err) = parse_tool_json_args(s);
                        (s.clone(), parsed, err)
                    }
                    Some(v @ Value::Object(_)) => (
                        serde_json::to_string(v).unwrap_or_default(),
                        v.clone(),
                        None,
                    ),
                    _ => ("{}".to_string(), json!({}), None),
                };
                charge_content(
                    &mut content_bytes,
                    call_id
                        .len()
                        .saturating_add(name.len())
                        .saturating_add(raw_arguments.len()),
                    "OpenAI Responses",
                )?;
                let safe_args = if parse_error.is_some() {
                    "{}"
                } else {
                    raw_arguments.as_str()
                };
                stored_items.push(json!({
                    "type": "function_call",
                    "call_id": call_id,
                    "name": name,
                    "arguments": safe_args,
                }));
                tool_calls.push(ToolCall {
                    id: call_id,
                    name,
                    raw_arguments,
                    input,
                    parse_error,
                    extra_content: None,
                });
            }
            _ => {}
        }
    }

    let text = if !text_parts.is_empty() {
        text_parts.join("")
    } else if !streamed_text.is_empty() {
        streamed_text.clone()
    } else if refused {
        refusal_parts.join("")
    } else {
        String::new()
    };
    if streamed_text.is_empty() && tool_calls.is_empty() && !text.is_empty() {
        if let Some(cb) = on_delta {
            cb(&text);
        }
    }

    let status = resp_obj
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str);
    let incomplete_reason = resp_obj
        .and_then(|r| r.get("incomplete_details"))
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str);
    let stop_reason = if refused || incomplete_reason == Some("content_filter") {
        StopReason::Refusal
    } else if status == Some("incomplete") && incomplete_reason == Some("max_output_tokens") {
        StopReason::MaxTokens
    } else if !saw_terminal {
        StopReason::PrematureEof
    } else if !tool_calls.is_empty() {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    };

    let has_assistant_content =
        !text.is_empty() || !tool_calls.is_empty() || !stored_items.is_empty();
    let assistant_message = json!({
        "role": "assistant",
        "content": text,
        "_responses_items": stored_items,
    });

    Ok(StepOutput {
        text,
        thinking: thinking_parts.join("\n"),
        tool_calls,
        assistant_message,
        has_assistant_content,
        served_model,
        usage,
        stop_reason,
    })
}

fn classify_anthropic_stop(
    saw_stop: bool,
    stop_reason: Option<&str>,
    has_tools: bool,
) -> StopReason {
    if stop_reason == Some("refusal") {
        return StopReason::Refusal;
    }
    if stop_reason == Some("max_tokens") {
        return StopReason::MaxTokens;
    }
    if !saw_stop && stop_reason.is_none() {
        return StopReason::PrematureEof;
    }
    if has_tools || stop_reason == Some("tool_use") {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    }
}

/// Read an Anthropic Messages SSE stream (or fall back cleanly to JSON).
fn read_anthropic_response(
    resp: ureq::Response,
    on_delta: Option<StreamCallback<'_>>,
    abort_check: &dyn Fn() -> Option<StreamAbort>,
    watchdog_cfg: StreamWatchdogConfig,
) -> Result<StepOutput> {
    if !is_sse_response(&resp) {
        let text = read_bounded_json_body(resp, "Anthropic", abort_check)?;
        let val: Value = serde_json::from_str(&text)?;
        return parse_anthropic_json(&val, on_delta);
    }

    enum BlockAcc {
        Text(String),
        Thinking {
            thinking: String,
            signature: String,
        },
        RedactedThinking(String),
        Tool {
            id: String,
            name: String,
            json_buf: String,
        },
        Ignored,
    }

    let watchdog = StreamWatchdog::new(watchdog_cfg);
    let combined_abort = || abort_check().or_else(|| watchdog.check());
    let mut sse = SseReader::new(resp.into_reader(), "Anthropic");
    let mut served_model: Option<String> = None;
    let mut usage = StepUsage {
        accounting: TokenAccounting::Exclusive,
        ..StepUsage::default()
    };
    let mut blocks: BTreeMap<usize, BlockAcc> = BTreeMap::new();
    let mut cumulative_text = String::new();
    let mut saw_tool = false;
    let mut saw_message_stop = false;
    let mut stop_reason_raw: Option<String> = None;
    let mut content_bytes: usize = 0;

    loop {
        if let Some(reason) = combined_abort() {
            return Err(stream_abort_error(reason));
        }
        let Some(frame) = sse.next_event(&combined_abort)? else {
            break;
        };
        let data = frame.data.trim();
        if data.is_empty() {
            continue;
        }
        let ev = match serde_json::from_str::<Value>(data) {
            Ok(v) => v,
            Err(err) => {
                if frame.event.as_deref() == Some("error") {
                    return Err(Error::msg(format!(
                        "Anthropic stream error: {}",
                        truncate_chars(data, 320)
                    )));
                }
                return Err(Error::json(
                    format!(
                        "malformed Anthropic SSE JSON frame: {}",
                        truncate_chars(data, 160)
                    ),
                    err,
                ));
            }
        };
        let ev_type = ev
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref());
        match ev_type {
            Some("error") => {
                let detail = ev.get("error").unwrap_or(&ev).to_string();
                return Err(Error::msg(format!(
                    "Anthropic stream error: {}",
                    truncate_chars(&detail, 320)
                )));
            }
            Some("message_start") => {
                if let Some(msg) = ev.get("message") {
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        served_model =
                            Some(validate_served_model(m, &mut content_bytes, "Anthropic")?);
                    }
                    if let Some(u) = msg.get("usage").filter(|v| v.is_object()) {
                        usage.merge_anthropic(u);
                    }
                }
            }
            Some("message_delta") => {
                if let Some(sr) = ev
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    stop_reason_raw = Some(sr.to_string());
                }
                if let Some(u) = ev.get("usage").filter(|v| v.is_object()) {
                    usage.merge_anthropic(u);
                }
            }
            Some("message_stop") => {
                saw_message_stop = true;
                sse.drain_to_eof_for_keepalive();
                break;
            }
            Some("content_block_start") => {
                let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if !blocks.contains_key(&idx) && blocks.len() >= MAX_SSE_BLOCKS {
                    return Err(Error::invalid_input(
                        "Anthropic SSE content block count exceeded safety limit",
                    ));
                }
                let cb = ev.get("content_block");
                let acc = match cb.and_then(|b| b.get("type")).and_then(Value::as_str) {
                    Some("text") => {
                        watchdog.note_actionable();
                        let init = cb
                            .and_then(|b| b.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        charge_content(&mut content_bytes, init.len(), "Anthropic")?;
                        if !init.is_empty() {
                            cumulative_text.push_str(&init);
                            if !saw_tool {
                                if let Some(f) = on_delta {
                                    f(&cumulative_text);
                                }
                            }
                        }
                        BlockAcc::Text(init)
                    }
                    Some("thinking") => {
                        watchdog.note_progress();
                        let thinking = cb
                            .and_then(|b| b.get("thinking"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let signature = cb
                            .and_then(|b| b.get("signature"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        charge_content(
                            &mut content_bytes,
                            thinking.len().saturating_add(signature.len()),
                            "Anthropic",
                        )?;
                        BlockAcc::Thinking {
                            thinking,
                            signature,
                        }
                    }
                    Some("redacted_thinking") => {
                        watchdog.note_progress();
                        let data = cb
                            .and_then(|b| b.get("data"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        charge_content(&mut content_bytes, data.len(), "Anthropic")?;
                        BlockAcc::RedactedThinking(data)
                    }
                    Some("tool_use") => {
                        saw_tool = true;
                        watchdog.note_actionable();
                        let id = cb
                            .and_then(|b| b.get("id"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("toolu_{idx}"));
                        let name = cb
                            .and_then(|b| b.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let init_json = cb
                            .and_then(|b| b.get("input"))
                            .and_then(Value::as_object)
                            .filter(|obj| !obj.is_empty())
                            .and_then(|obj| serde_json::to_string(obj).ok())
                            .unwrap_or_default();
                        charge_content(
                            &mut content_bytes,
                            id.len()
                                .saturating_add(name.len())
                                .saturating_add(init_json.len()),
                            "Anthropic",
                        )?;
                        BlockAcc::Tool {
                            id,
                            name,
                            json_buf: init_json,
                        }
                    }
                    _ => BlockAcc::Ignored,
                };
                blocks.insert(idx, acc);
            }
            Some("content_block_stop") => {
                watchdog.note_progress();
            }
            Some("content_block_delta") => {
                let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(delta) = ev.get("delta") else {
                    continue;
                };
                if let Some(acc) = blocks.get_mut(&idx) {
                    match (acc, delta.get("type").and_then(Value::as_str)) {
                        (BlockAcc::Text(buf), Some("text_delta")) => {
                            if let Some(piece) = delta.get("text").and_then(Value::as_str) {
                                watchdog.note_actionable();
                                charge_content(&mut content_bytes, piece.len(), "Anthropic")?;
                                buf.push_str(piece);
                                cumulative_text.push_str(piece);
                                if !saw_tool {
                                    if let Some(f) = on_delta {
                                        f(&cumulative_text);
                                    }
                                }
                            }
                        }
                        (BlockAcc::Thinking { thinking, .. }, Some("thinking_delta")) => {
                            if let Some(piece) = delta.get("thinking").and_then(Value::as_str) {
                                watchdog.note_progress();
                                charge_content(&mut content_bytes, piece.len(), "Anthropic")?;
                                thinking.push_str(piece);
                            }
                        }
                        (BlockAcc::Thinking { signature, .. }, Some("signature_delta")) => {
                            if let Some(piece) = delta.get("signature").and_then(Value::as_str) {
                                watchdog.note_progress();
                                charge_content(&mut content_bytes, piece.len(), "Anthropic")?;
                                signature.push_str(piece);
                            }
                        }
                        (BlockAcc::Tool { json_buf, .. }, Some("input_json_delta")) => {
                            if let Some(piece) = delta.get("partial_json").and_then(Value::as_str) {
                                watchdog.note_actionable();
                                charge_content(&mut content_bytes, piece.len(), "Anthropic")?;
                                json_buf.push_str(piece);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(reason) = abort_check() {
        return Err(stream_abort_error(reason));
    }

    let mut assistant_blocks = Vec::new();
    let mut tool_calls = Vec::new();
    let mut thinking_parts = Vec::new();
    for (_, acc) in blocks {
        match acc {
            BlockAcc::Text(t) => {
                if !t.is_empty() {
                    assistant_blocks.push(json!({ "type": "text", "text": t }));
                }
            }
            BlockAcc::Thinking {
                thinking,
                signature,
            } => {
                if !thinking.is_empty() {
                    thinking_parts.push(thinking.clone());
                }
                // Anthropic requires a valid signature on replayed thinking blocks; omit unsigned
                // truncated blocks from history while preserving `thinking` for MaxTokens handoff.
                if !signature.is_empty() {
                    assistant_blocks.push(json!({
                        "type": "thinking",
                        "thinking": thinking,
                        "signature": signature,
                    }));
                }
            }
            BlockAcc::RedactedThinking(data) => {
                if !data.is_empty() {
                    assistant_blocks.push(json!({
                        "type": "redacted_thinking",
                        "data": data,
                    }));
                }
            }
            BlockAcc::Tool { id, name, json_buf } => {
                let (input, parse_error) = parse_tool_json_args(&json_buf);
                assistant_blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
                tool_calls.push(ToolCall {
                    id,
                    name,
                    raw_arguments: json_buf,
                    input,
                    parse_error,
                    extra_content: None,
                });
            }
            BlockAcc::Ignored => {}
        }
    }

    let stop_reason = classify_anthropic_stop(
        saw_message_stop,
        stop_reason_raw.as_deref(),
        !tool_calls.is_empty(),
    );
    let has_assistant_content = !assistant_blocks.is_empty();
    let assistant_message = json!({ "role": "assistant", "content": assistant_blocks });

    Ok(StepOutput {
        text: cumulative_text,
        thinking: thinking_parts.join("\n"),
        tool_calls,
        assistant_message,
        has_assistant_content,
        served_model,
        usage,
        stop_reason,
    })
}

fn parse_anthropic_json(resp: &Value, on_delta: Option<StreamCallback<'_>>) -> Result<StepOutput> {
    if resp.get("type").and_then(Value::as_str) == Some("error") {
        let detail = resp.get("error").unwrap_or(resp).to_string();
        return Err(Error::msg(format!(
            "Anthropic error: {}",
            truncate_chars(&detail, 320)
        )));
    }
    let mut content_bytes: usize = 0;
    let served_model = match resp.get("model").and_then(Value::as_str) {
        Some(m) => Some(validate_served_model(m, &mut content_bytes, "Anthropic")?),
        None => None,
    };
    let blocks = resp
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::msg(format!(
                "missing content array in Anthropic response: {}",
                truncate_chars(&resp.to_string(), 260)
            ))
        })?;
    if blocks.len() > MAX_SSE_BLOCKS {
        return Err(Error::invalid_input(
            "Anthropic JSON content block count exceeded safety limit",
        ));
    }
    let mut text_parts = Vec::new();
    let mut thinking_parts = Vec::new();
    let mut tool_calls = Vec::new();
    let mut assistant_blocks = Vec::new();
    for (idx, blk) in blocks.iter().enumerate() {
        match blk.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = blk.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        text_parts.push(t);
                        assistant_blocks.push(blk.clone());
                    }
                }
            }
            Some("thinking") => {
                if let Some(t) = blk.get("thinking").and_then(Value::as_str) {
                    if !t.is_empty() {
                        thinking_parts.push(t);
                    }
                }
                if blk
                    .get("signature")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    assistant_blocks.push(blk.clone());
                }
            }
            Some("redacted_thinking") => {
                if blk
                    .get("data")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    assistant_blocks.push(blk.clone());
                }
            }
            Some("tool_use") => {
                let id = blk
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("toolu_{idx}"));
                let name = blk
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let input = blk.get("input").cloned().unwrap_or_else(|| json!({}));
                let raw_arguments = serde_json::to_string(&input).unwrap_or_default();
                tool_calls.push(ToolCall {
                    id,
                    name,
                    raw_arguments,
                    input,
                    parse_error: None,
                    extra_content: None,
                });
                assistant_blocks.push(blk.clone());
            }
            _ => {}
        }
    }
    let text = text_parts.join("");
    if tool_calls.is_empty() && !text.is_empty() {
        if let Some(cb) = on_delta {
            cb(&text);
        }
    }
    let mut usage = StepUsage {
        accounting: TokenAccounting::Exclusive,
        ..StepUsage::default()
    };
    if let Some(u) = resp.get("usage").filter(|v| v.is_object()) {
        usage.merge_anthropic(u);
    }
    let stop_reason_raw = resp.get("stop_reason").and_then(Value::as_str);
    let stop_reason = classify_anthropic_stop(true, stop_reason_raw, !tool_calls.is_empty());
    let has_assistant_content = !assistant_blocks.is_empty();
    let assistant_message = json!({ "role": "assistant", "content": assistant_blocks });
    Ok(StepOutput {
        text,
        thinking: thinking_parts.join("\n"),
        tool_calls,
        assistant_message,
        has_assistant_content,
        served_model,
        usage,
        stop_reason,
    })
}

fn extract_openai_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                if p.get("type").and_then(Value::as_str) == Some("text") {
                    p.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn parse_openai_tool_calls(val: Option<&Value>) -> Vec<ToolCall> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{idx}"));
            let func = item.get("function")?;
            let name = func.get("name").and_then(Value::as_str)?.to_string();
            let raw_args = func.get("arguments");
            let (raw_arguments, input, parse_error) = match raw_args {
                Some(Value::String(s)) => {
                    let (parsed, err) = parse_tool_json_args(s);
                    (s.clone(), parsed, err)
                }
                Some(v @ Value::Object(_)) => (
                    serde_json::to_string(v).unwrap_or_default(),
                    v.clone(),
                    None,
                ),
                _ => ("{}".to_string(), json!({}), None),
            };
            let extra_content = item.get("extra_content").filter(|v| !v.is_null()).cloned();
            Some(ToolCall {
                id,
                name,
                raw_arguments,
                input,
                parse_error,
                extra_content,
            })
        })
        .collect()
}
