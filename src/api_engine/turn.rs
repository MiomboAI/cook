//! Unified straight-line step loop (`call model -> run tool waves -> checkpoint`) and
//! [`TurnGovernor`] (step/wall-clock limits, lossless live steering, and cancellation).

use crate::api_engine::session::{
    format_trim_note, history_wire_char_len, insert_trim_notice, trim_history_low_water_at_root,
    RequestUsage, SessionStore, StoredSession, TrimReport, TurnStepStats, IMAGE_BUDGET_CHARS,
};
use crate::api_engine::tools::{
    execute_tool_batch, truncate_chars, ToolContext, ToolExecution, ToolOutput,
};
use crate::api_engine::wire::{
    append_steer_message, append_tool_results, build_request_body, count_images_in_messages,
    evict_oldest_images_in_messages, messages_contain_images, read_step_response,
    rollback_steer_edits, strip_tool_calls_from_assistant_message, RequestOptions, SteerUndo,
    StepOutput, StopReason, StreamAbort, StreamWatchdogConfig, ToolMode,
};
use crate::api_engine::{
    ApiConfig, ApiProtocol, CompletionCheck, ModelCaps, ModelCapsCache,
    DEFAULT_ANTHROPIC_MAX_TOKENS, FALLBACK_ANTHROPIC_MAX_TOKENS, MIN_MAX_HISTORY_CHARS,
};
use crate::engine::{InterruptMask, StreamCallback, TurnInterrupt, TurnOutcome, TurnRequest};
use crate::error::{Error, ErrorKind, Result};
use crate::store::{fnv1a_u64, now_ms, ProgressTask, TaskStatus, TurnProgress};
use serde_json::Value;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_RETRY_AFTER_MS: u64 = 30_000;
const MAX_HTTP_ATTEMPTS: usize = 5;
const MAX_RATE_LIMIT_ATTEMPTS: usize = 7;
const MAX_COMPAT_RETRIES: usize = 8;
const MAX_EMPTY_RETRIES: usize = 2;
const MAX_TRUNCATED_RETRIES: usize = 3;
const MAX_EOF_RETRIES: usize = 2;
const MAX_ACTIVE_INLINE_IMAGES: usize = 4;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
const MIN_POSIX_TIMEOUT: Duration = Duration::from_millis(1);
const LOW_TIME_WARN_SECS: u64 = 45;
const MIN_BUDGET_FOR_TIME_WARN_SECS: u64 = 120;
const BUDGET_SIGNAL_MIN_STEPS: usize = 6;
const BUDGET_SIGNAL_MIN_ELAPSED_SECS: u64 = 60;
const BUDGET_SIGNAL_MIN_CTX_PCT: usize = 70;
const OUTPUT_ALLOWANCE_INITIAL_BYTES: usize = 32 * 1024;
const OUTPUT_ALLOWANCE_CREDIT_BYTES: usize = 8 * 1024;
const OUTPUT_ALLOWANCE_MAX_BYTES: usize = 64 * 1024;
const COMPLETION_CHECK_MIN_REMAINING_SECS: u64 = 30;
const COMPLETION_CHECK_PROMPT: &str = "\
Before finishing, compare the actual result against the complete original request.
What remains unverified, incomplete, or dependent on an assumption?
If further work could materially improve correctness, do it now.
Otherwise finalize concisely.";
const CANCEL_WATCH_POLL: Duration = Duration::from_millis(25);
const MAX_STEERS_PER_POLL: usize = 32;
/// Time-to-live before auto-downgraded per-model API capabilities are re-checked so a transient
/// upstream HTTP 400 does not disable vision/effort for the lifetime of a long-running daemon.
const MODEL_CAPS_TTL: Duration = Duration::from_secs(30 * 60);
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetStop {
    MaxSteps(usize),
    TurnDeadline(u64),
}

enum ApiCallError {
    Http { status: u16, detail: String },
    Cancelled,
    Other(Error),
}

impl ApiCallError {
    fn into_error(self) -> Error {
        match self {
            Self::Http { status, detail } => Error::msg(format!(
                "API HTTP {status}: {}",
                truncate_chars(&detail, 320)
            )),
            Self::Cancelled => Error::cancelled("cancelled or turn deadline reached"),
            Self::Other(err) => err,
        }
    }
}

/// Coordinates wall-clock deadline, step limit, cancellation, and lossless live steering for one turn.
struct TurnGovernor<'a> {
    started: Instant,
    deadline: Instant,
    turn_budget_secs: u64,
    max_steps: usize,
    cancelled: Arc<AtomicBool>,
    pending_steers: Mutex<Vec<String>>,
    poll_interrupt: Option<crate::engine::InterruptCallback<'a>>,
}

impl<'a> TurnGovernor<'a> {
    fn new(
        turn_budget: Duration,
        max_steps: usize,
        poll_interrupt: Option<crate::engine::InterruptCallback<'a>>,
    ) -> Self {
        let started = Instant::now();
        Self {
            started,
            deadline: started + turn_budget,
            turn_budget_secs: turn_budget.as_secs().max(1),
            max_steps,
            cancelled: Arc::new(AtomicBool::new(false)),
            pending_steers: Mutex::new(Vec::new()),
            poll_interrupt,
        }
    }

    /// Build a bounded grace-period governor for `graceful_wrap_up` sharing the EXACT same
    /// cancellation atomic so any cancel observed during wrap-up propagates back to the outer loop.
    fn for_wrap_up(&self, grace: Duration) -> Self {
        let now = Instant::now();
        Self {
            started: self.started,
            deadline: now + grace,
            turn_budget_secs: self.turn_budget_secs,
            max_steps: self.max_steps,
            cancelled: Arc::clone(&self.cancelled),
            pending_steers: Mutex::new(Vec::new()),
            poll_interrupt: self.poll_interrupt,
        }
    }

    fn poll_with(&self, mask: InterruptMask) {
        if self.cancelled.load(Ordering::Relaxed) {
            return;
        }
        let Some(cb) = self.poll_interrupt else {
            return;
        };
        let max_iters = match mask {
            InterruptMask::CancelOnly => 1,
            InterruptMask::CancelOrSteer => MAX_STEERS_PER_POLL,
        };
        for _ in 0..max_iters {
            match cb(mask) {
                None => break,
                Some(TurnInterrupt::Cancel) => {
                    self.cancelled.store(true, Ordering::Relaxed);
                    break;
                }
                Some(TurnInterrupt::Steer(text)) => self
                    .pending_steers
                    .lock()
                    .expect("steer buffer lock poisoned")
                    .push(text),
            }
        }
    }

    fn poll_cancel_only(&self) {
        self.poll_with(InterruptMask::CancelOnly);
    }

    fn poll_all(&self) {
        self.poll_with(InterruptMask::CancelOrSteer);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn take_steers(&self) -> Vec<String> {
        let mut guard = self
            .pending_steers
            .lock()
            .expect("steer buffer lock poisoned");
        std::mem::take(&mut *guard)
    }

    fn check_budget(&self, completed_steps: usize) -> Option<BudgetStop> {
        if completed_steps >= self.max_steps {
            return Some(BudgetStop::MaxSteps(self.max_steps));
        }
        if Instant::now() >= self.deadline {
            return Some(BudgetStop::TurnDeadline(self.turn_budget_secs));
        }
        None
    }
}

struct TurnState<'a> {
    side_effects_executed: bool,
    applied_steers: usize,
    session_id: &'a str,
    session: &'a mut StoredSession,
    active_turn_start: usize,
    active_root_block_idx: usize,
    stats: TurnStepStats,
    served_model: Option<String>,
}

/// HTTP transport and per-`(endpoint, model)` capability registry shared across calls inside [`run_unified_turn`].
pub(super) struct TurnRuntime<'a> {
    pub(super) cfg: &'a ApiConfig,
    pub(super) http: &'a ureq::Agent,
    pub(super) store: &'a SessionStore,
    pub(super) caps_by_model: &'a ModelCapsCache,
}

impl TurnState<'_> {
    fn classify_error(&self, err: Error) -> Error {
        let err = err.with_applied_steers(self.applied_steers);
        if self.side_effects_executed {
            err.with_side_effects()
        } else {
            err
        }
    }

    fn checkpoint(&self, store: &SessionStore) -> Result<()> {
        store
            .save_checkpoint(self.session_id, self.session)
            .map_err(|err| self.classify_error(err))
    }

    fn checkpoint_ephemeral(&self, store: &SessionStore) -> Result<()> {
        store
            .save_checkpoint_ephemeral(self.session_id, self.session)
            .map_err(|err| self.classify_error(err))
    }
}

impl TurnRuntime<'_> {
    fn caps_key(&self) -> (String, String) {
        (self.cfg.endpoint_url(), self.cfg.model.clone())
    }

    fn model_caps(&self) -> ModelCaps {
        let key = self.caps_key();
        let guard = self.caps_by_model.lock().expect("model caps lock poisoned");
        match guard.get(&key) {
            Some(&(caps, updated_at)) if updated_at.elapsed() < MODEL_CAPS_TTL => caps,
            _ => ModelCaps::default(),
        }
    }

    fn update_model_caps(&self, f: impl FnOnce(&mut ModelCaps)) {
        let key = self.caps_key();
        let now = Instant::now();
        let mut guard = self.caps_by_model.lock().expect("model caps lock poisoned");
        let entry = guard
            .entry(key)
            .or_insert_with(|| (ModelCaps::default(), now));
        if entry.1.elapsed() >= MODEL_CAPS_TTL {
            entry.0 = ModelCaps::default();
        }
        f(&mut entry.0);
        entry.1 = now;
    }
    fn sleep_cancel_aware(
        dur: Duration,
        gov: &TurnGovernor<'_>,
    ) -> std::result::Result<(), ApiCallError> {
        let wake = Instant::now() + dur;
        while Instant::now() < wake {
            gov.poll_cancel_only();
            if gov.is_cancelled() {
                return Err(ApiCallError::Cancelled);
            }
            if Instant::now() >= gov.deadline {
                return Err(ApiCallError::Other(Error::timeout("turn deadline reached")));
            }
            let step = wake
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50));
            if step.is_zero() {
                break;
            }
            thread::sleep(step);
        }
        Ok(())
    }

    fn post_stream_raw(
        &self,
        url: &str,
        session_id: &str,
        body: &Value,
        gov: &TurnGovernor<'_>,
        mut usage: [&mut RequestUsage; 2],
        mut retry: Option<&'static str>,
    ) -> std::result::Result<ureq::Response, ApiCallError> {
        let payload = serde_json::to_string(body).map_err(|e| ApiCallError::Other(e.into()))?;
        let mut backoff_ms = 500u64;
        let mut general_attempts = 0usize;
        let mut rate_limit_attempts = 0usize;
        loop {
            gov.poll_cancel_only();
            if gov.is_cancelled() {
                return Err(ApiCallError::Cancelled);
            }
            let remaining = gov.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ApiCallError::Other(Error::timeout("turn deadline reached")));
            }
            let idle_timeout = self
                .cfg
                .http_idle_timeout
                .min(self.cfg.http_timeout)
                .max(MIN_POSIX_TIMEOUT);
            let mut req = self.http.post(url).set("Content-Type", "application/json");
            // In ureq 2.x, `Request::timeout()` overrides `AgentBuilder::timeout_read()`.
            // Only bind a per-request total deadline when remaining turn budget is tighter than
            // `idle_timeout`; otherwise let `timeout_read` recover stalled sockets promptly while
            // `abort_check` enforces `gov.deadline` on active SSE streams.
            if remaining <= idle_timeout {
                req = req.timeout(remaining.max(MIN_POSIX_TIMEOUT));
            }
            if !session_id.is_empty() {
                req = req.set("x-session-affinity", session_id);
            }
            match self.cfg.protocol {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                    req = req.set("Authorization", &format!("Bearer {}", self.cfg.api_key));
                }
                ApiProtocol::Anthropic => {
                    req = req
                        .set("x-api-key", &self.cfg.api_key)
                        .set("anthropic-version", ANTHROPIC_VERSION);
                }
            }
            // Count actual sends in both scopes. Cancellation or a deadline during
            // backoff must never count as a retry that was only scheduled.
            for counters in &mut usage {
                counters.record_attempt(retry);
            }
            match req.send_string(&payload) {
                Ok(resp) => return Ok(resp),
                Err(ureq::Error::Status(code, resp)) => {
                    let retry_after = parse_retry_after_ms(&resp);
                    let detail = match read_bounded_error_body(resp, MAX_ERROR_BODY_BYTES, gov) {
                        Ok(s) => s,
                        Err(ErrorBodyReadErr::Cancelled) => return Err(ApiCallError::Cancelled),
                        Err(ErrorBodyReadErr::Deadline) => {
                            return Err(ApiCallError::Other(Error::timeout(format!(
                                "HTTP {code} error body timed out at turn deadline"
                            ))));
                        }
                        Err(ErrorBodyReadErr::Io(partial, err)) => {
                            gov.poll_cancel_only();
                            if gov.is_cancelled() {
                                return Err(ApiCallError::Cancelled);
                            }
                            if Instant::now() >= gov.deadline {
                                return Err(ApiCallError::Other(Error::timeout(format!(
                                    "HTTP {code} error body timed out at turn deadline"
                                ))));
                            }
                            if partial.is_empty() {
                                format!("(error body read failed: {err})")
                            } else {
                                format!("{partial} (truncated: {err})")
                            }
                        }
                    };
                    gov.poll_cancel_only();
                    if gov.is_cancelled() {
                        return Err(ApiCallError::Cancelled);
                    }
                    if code == 429 && rate_limit_attempts + 1 < MAX_RATE_LIMIT_ATTEMPTS {
                        rate_limit_attempts += 1;
                        retry = Some("rate_limit");
                        let floor_ms = backoff_ms.max(1_000);
                        let wait_ms = retry_after
                            .unwrap_or_else(|| jitter_backoff_ms(floor_ms, rate_limit_attempts))
                            .min(MAX_RETRY_AFTER_MS);
                        Self::sleep_cancel_aware(Duration::from_millis(wait_ms), gov)?;
                        backoff_ms = (floor_ms * 2).min(MAX_RETRY_AFTER_MS);
                        continue;
                    }
                    let retryable =
                        matches!(code, 408 | 500 | 502 | 503 | 504 | 520 | 522 | 524 | 529);
                    if retryable && general_attempts + 1 < MAX_HTTP_ATTEMPTS {
                        general_attempts += 1;
                        retry = Some("http_status");
                        let wait_ms = retry_after
                            .unwrap_or_else(|| jitter_backoff_ms(backoff_ms, general_attempts))
                            .min(MAX_RETRY_AFTER_MS);
                        Self::sleep_cancel_aware(Duration::from_millis(wait_ms), gov)?;
                        backoff_ms = (backoff_ms * 2).min(MAX_RETRY_AFTER_MS);
                        continue;
                    }
                    return Err(ApiCallError::Http {
                        status: code,
                        detail,
                    });
                }
                Err(ureq::Error::Transport(tr)) => {
                    gov.poll_cancel_only();
                    if gov.is_cancelled() {
                        return Err(ApiCallError::Cancelled);
                    }
                    if Instant::now() >= gov.deadline {
                        return Err(ApiCallError::Other(Error::timeout("turn deadline reached")));
                    }
                    if is_transient_transport(&tr) && general_attempts + 1 < MAX_HTTP_ATTEMPTS {
                        general_attempts += 1;
                        retry = Some("transport");
                        let wait_ms =
                            jitter_backoff_ms(backoff_ms, general_attempts).min(MAX_RETRY_AFTER_MS);
                        Self::sleep_cancel_aware(Duration::from_millis(wait_ms), gov)?;
                        backoff_ms = (backoff_ms * 2).min(MAX_RETRY_AFTER_MS);
                        continue;
                    }
                    if is_timeout_transport(&tr) {
                        return Err(ApiCallError::Other(Error::timeout(format!(
                            "calling LLM API: {tr}"
                        ))));
                    }
                    return Err(ApiCallError::Other(Error::io(
                        "calling LLM API",
                        io::Error::other(tr.to_string()),
                    )));
                }
            }
        }
    }

    /// Execute one pure model API call with automatic HTTP 400/422 capability negotiation
    /// (`stream_options`, `reasoning_content`, `max_completion_tokens`, `effort`, `tool_choice`,
    /// tiered multi-image vision recovery) and premature-EOF / mid-stream I/O retry.
    #[allow(clippy::too_many_arguments)]
    fn call_model_step<'a>(
        &self,
        url: &str,
        session_id: &'a str,
        session: &mut StoredSession,
        opts: RequestOptions<'a>,
        on_delta: Option<StreamCallback<'_>>,
        gov: &TurnGovernor<'_>,
        requests: &mut RequestUsage,
        mut retry: Option<&'static str>,
    ) -> Result<StepOutput> {
        let mut eof_retries = 0usize;
        let mut compat_retries = 0usize;
        let mut request_messages_override: Option<Vec<Value>> = None;
        loop {
            let caps = self.model_caps();
            let mut effective_opts = opts;
            effective_opts.include_stream_usage = opts.include_stream_usage
                && self.cfg.protocol == ApiProtocol::OpenAi
                && caps.stream_options;
            effective_opts.send_active_reasoning = matches!(
                self.cfg.protocol,
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses
            ) && caps.active_reasoning;
            effective_opts.send_encrypted_reasoning = self.cfg.protocol
                == ApiProtocol::OpenAiResponses
                && opts.send_encrypted_reasoning
                && caps.include_encrypted_reasoning;
            effective_opts.prompt_cache_key = (self.cfg.protocol == ApiProtocol::OpenAiResponses
                && !session_id.is_empty())
            .then_some(session_id);
            effective_opts.send_images = opts.send_images && caps.vision;
            effective_opts.use_max_completion_tokens =
                self.cfg.protocol == ApiProtocol::OpenAi && caps.max_completion_tokens;
            effective_opts.send_effort = opts.send_effort && caps.effort;
            effective_opts.send_adaptive_thinking = self.cfg.protocol == ApiProtocol::Anthropic
                && effective_opts.send_effort
                && opts.send_adaptive_thinking
                && caps.adaptive_thinking;
            effective_opts.max_tokens_override = if self.cfg.protocol == ApiProtocol::Anthropic
                && caps.anthropic_max_tokens_fallback
                && self.cfg.max_tokens == Some(DEFAULT_ANTHROPIC_MAX_TOKENS)
            {
                Some(FALLBACK_ANTHROPIC_MAX_TOKENS)
            } else {
                opts.max_tokens_override
            };
            effective_opts.omit_max_tokens = opts.omit_max_tokens
                || (self.cfg.protocol != ApiProtocol::Anthropic && caps.omit_max_tokens);
            if effective_opts.tool_mode == ToolMode::DisabledKeepSchema && !caps.tool_choice_none {
                effective_opts.tool_mode = ToolMode::OmitTools;
            }

            let wire_messages = request_messages_override
                .as_deref()
                .unwrap_or(&session.messages);
            let body = build_request_body(
                self.cfg,
                session.system.as_deref(),
                wire_messages,
                effective_opts,
            );
            let resp = match self.post_stream_raw(
                url,
                session_id,
                &body,
                gov,
                [&mut *requests, &mut session.usage.requests],
                retry,
            ) {
                Ok(r) => r,
                Err(ApiCallError::Http {
                    status: status @ (400 | 422),
                    detail,
                }) if compat_retries < MAX_COMPAT_RETRIES => {
                    retry = Some("compatibility");
                    let lower = detail.to_ascii_lowercase();
                    if effective_opts.include_stream_usage && lower.contains("stream_options") {
                        self.update_model_caps(|c| c.stream_options = false);
                        eprintln!(
                            "api_engine: disabling stream_options for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol == ApiProtocol::OpenAi
                        && effective_opts.send_active_reasoning
                        && (lower.contains("reasoning_content")
                            || lower.contains("reasoning_details"))
                    {
                        self.update_model_caps(|c| c.active_reasoning = false);
                        eprintln!(
                            "api_engine: disabling reasoning replay for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol == ApiProtocol::OpenAi
                        && self.cfg.max_tokens.is_some()
                        && !effective_opts.use_max_completion_tokens
                        && lower.contains("max_completion_tokens")
                    {
                        self.update_model_caps(|c| c.max_completion_tokens = true);
                        eprintln!(
                            "api_engine: switching to max_completion_tokens for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol != ApiProtocol::Anthropic
                        && self.cfg.max_tokens.is_some()
                        && !effective_opts.omit_max_tokens
                        && (lower.contains("max_tokens")
                            || lower.contains("max_completion_tokens")
                            || lower.contains("max_output_tokens"))
                        && (lower.contains("exceed")
                            || lower.contains("maximum")
                            || lower.contains("too large")
                            || lower.contains("at most")
                            || lower.contains("less than")
                            || lower.contains("limit")
                            || lower.contains("range"))
                    {
                        self.update_model_caps(|c| c.omit_max_tokens = true);
                        eprintln!(
                            "api_engine: omitting max_tokens cap for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol == ApiProtocol::Anthropic
                        && effective_opts.send_adaptive_thinking
                        && self.cfg.effort.is_some()
                        && (lower.contains("thinking") || lower.contains("adaptive"))
                    {
                        self.update_model_caps(|c| c.adaptive_thinking = false);
                        eprintln!(
                            "api_engine: disabling adaptive thinking block for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol == ApiProtocol::Anthropic
                        && !caps.anthropic_max_tokens_fallback
                        && self.cfg.max_tokens == Some(DEFAULT_ANTHROPIC_MAX_TOKENS)
                        && lower.contains("max_tokens")
                    {
                        self.update_model_caps(|c| c.anthropic_max_tokens_fallback = true);
                        eprintln!(
                            "api_engine: falling back default Anthropic max_tokens to {FALLBACK_ANTHROPIC_MAX_TOKENS} for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if self.cfg.protocol == ApiProtocol::OpenAiResponses
                        && effective_opts.send_encrypted_reasoning
                        && (lower.contains("encrypted_content") || lower.contains("include"))
                    {
                        self.update_model_caps(|c| c.include_encrypted_reasoning = false);
                        eprintln!(
                            "api_engine: disabling encrypted reasoning include for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if effective_opts.send_effort
                        && self.cfg.effort.is_some()
                        && (lower.contains("reasoning_effort")
                            || lower.contains("reasoning.effort")
                            || lower.contains("output_config")
                            || (lower.contains("effort")
                                && (lower.contains("unsupported")
                                    || lower.contains("unknown")
                                    || lower.contains("invalid"))))
                    {
                        self.update_model_caps(|c| c.effort = false);
                        eprintln!(
                            "api_engine: disabling reasoning effort for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    if effective_opts.tool_mode == ToolMode::DisabledKeepSchema
                        && lower.contains("tool_choice")
                    {
                        self.update_model_caps(|c| c.tool_choice_none = false);
                        eprintln!(
                            "api_engine: falling back from tool_choice=none for {} after HTTP {status}",
                            self.cfg.model
                        );
                        compat_retries += 1;
                        continue;
                    }
                    let current_msgs = request_messages_override
                        .as_deref()
                        .unwrap_or(&session.messages);
                    if effective_opts.send_images && messages_contain_images(current_msgs) {
                        if is_vision_unsupported_err(&lower) {
                            self.update_model_caps(|c| c.vision = false);
                            eprintln!(
                                "api_engine: disabling inline vision for {} after HTTP {status}",
                                self.cfg.model
                            );
                            compat_retries += 1;
                            continue;
                        }
                        let img_count = count_images_in_messages(current_msgs);
                        if img_count > 1 && is_possible_multi_image_err(&lower) {
                            // Evict on a per-request copy so stored session images remain intact.
                            let mut copy = current_msgs.to_vec();
                            let evicted = evict_oldest_images_in_messages(
                                &mut copy,
                                1,
                                "[earlier image omitted after provider rejected multi-image payload; re-call view_image if needed]",
                            );
                            if evicted > 0 {
                                request_messages_override = Some(copy);
                                compat_retries += 1;
                                continue;
                            }
                        }
                        if img_count >= 1 && is_image_payload_err(&lower) {
                            let mut copy = current_msgs.to_vec();
                            let evicted = evict_oldest_images_in_messages(
                                &mut copy,
                                0,
                                "[image omitted after provider rejected image payload]",
                            );
                            if evicted > 0 {
                                request_messages_override = Some(copy);
                                compat_retries += 1;
                                continue;
                            }
                        }
                    }
                    return Err(ApiCallError::Http { status, detail }.into_error());
                }
                Err(err) => return Err(err.into_error()),
            };

            let remaining_for_step = gov.deadline.saturating_duration_since(Instant::now());
            let pre_action_timeout = if eof_retries == 0 {
                match self.cfg.pre_action_timeout {
                    Some(d) if d.is_zero() => None,
                    Some(d) => Some(d),
                    None if remaining_for_step >= Duration::from_secs(120) => {
                        let pct = Duration::from_secs((remaining_for_step.as_secs() * 55) / 100);
                        Some(pct.clamp(Duration::from_secs(75), Duration::from_secs(135)))
                    }
                    None => None,
                }
            } else {
                None
            };
            let content_idle_timeout = if eof_retries == 0 {
                self.cfg.http_idle_timeout
            } else {
                // Widen the semantic-progress window progressively on retries (2x, 3x, bounded by
                // http_timeout and remaining turn budget) so legitimately long provider thinking
                // phases (e.g. Anthropic adaptive thinking sending only SSE pings for >90s) finish
                // cleanly without sacrificing attempt-0 fast stall recovery.
                let scaled = self
                    .cfg
                    .http_idle_timeout
                    .saturating_mul((eof_retries + 1) as u32)
                    .min(self.cfg.http_timeout);
                if remaining_for_step.is_zero() {
                    scaled
                } else {
                    scaled.min(remaining_for_step)
                }
            };
            let watchdog_cfg = StreamWatchdogConfig {
                content_idle_timeout,
                pre_action_timeout,
            };
            let abort_check = || {
                gov.poll_cancel_only();
                if gov.is_cancelled() {
                    Some(StreamAbort::Cancel)
                } else if Instant::now() >= gov.deadline {
                    Some(StreamAbort::Deadline)
                } else {
                    None
                }
            };
            let step_out = match read_step_response(
                self.cfg.protocol,
                resp,
                on_delta,
                &abort_check,
                watchdog_cfg,
            ) {
                Ok(out) => out,
                Err(err) if err.is_cancelled() => return Err(err),
                Err(err) if err.kind() == ErrorKind::Timeout && Instant::now() >= gov.deadline => {
                    return Err(err);
                }
                Err(err)
                    if matches!(err.kind(), ErrorKind::Io | ErrorKind::Timeout)
                        && !gov.is_cancelled()
                        && Instant::now() < gov.deadline
                        && eof_retries < MAX_EOF_RETRIES =>
                {
                    eof_retries += 1;
                    retry = Some("stream");
                    if let Err(err) = Self::sleep_cancel_aware(
                        Duration::from_millis(300 * eof_retries as u64),
                        gov,
                    ) {
                        return Err(match err {
                            ApiCallError::Cancelled => {
                                Error::cancelled("cancelled during stream retry")
                            }
                            ApiCallError::Other(e) => e,
                            ApiCallError::Http { status, detail } => {
                                Error::msg(format!("HTTP {status}: {detail}"))
                            }
                        });
                    }
                    continue;
                }
                Err(err) => return Err(err),
            };
            if step_out.stop_reason == StopReason::PrematureEof && eof_retries < MAX_EOF_RETRIES {
                eof_retries += 1;
                retry = Some("stream");
                if let Err(err) =
                    Self::sleep_cancel_aware(Duration::from_millis(250 * eof_retries as u64), gov)
                {
                    return Err(match err {
                        ApiCallError::Cancelled => Error::cancelled("cancelled during EOF retry"),
                        ApiCallError::Other(e) => e,
                        ApiCallError::Http { status, detail } => {
                            Error::msg(format!("HTTP {status}: {detail}"))
                        }
                    });
                }
                continue;
            }
            if step_out.stop_reason == StopReason::PrematureEof {
                return Err(Error::msg(
                    "LLM SSE stream ended prematurely without completion marker",
                ));
            }
            return Ok(step_out);
        }
    }

    /// Compute the effective character budget for stored history after accounting for the system prompt.
    fn effective_history_budget(&self, session: &StoredSession) -> usize {
        let sys_len = session.system.as_deref().map_or(0, str::len);
        self.cfg
            .max_history_chars
            .saturating_sub(sys_len)
            .max(MIN_MAX_HISTORY_CHARS)
    }

    /// Keep history within `max_chars` using layered 70% low-water-mark compaction/trimming +
    /// lossless `.archive.jsonl` archival. Returns `true` if any messages were trimmed or compacted.
    fn enforce_context_budget(&self, state: &mut TurnState<'_>, max_chars: usize) -> Result<bool> {
        let send_active_reasoning = self.model_caps().active_reasoning;
        // Fast path (Cut #2): avoid deep-cloning JSON/image history on every normal under-budget step.
        let cur_chars = history_wire_char_len(
            &state.session.messages,
            self.cfg.protocol,
            state.active_turn_start,
            send_active_reasoning,
        );
        if cur_chars <= max_chars {
            return Ok(false);
        }
        let archive_hint = self.store.archive_path(state.session_id);
        let mut staged = state.session.messages.clone();
        let trim = trim_history_low_water_at_root(
            &mut staged,
            max_chars,
            self.cfg.protocol,
            state.active_turn_start,
            state.active_root_block_idx,
            send_active_reasoning,
            Some(archive_hint.as_path()),
        );
        if !trim.did_work() {
            return Ok(false);
        }
        let archive_path = self
            .store
            .archive_messages(state.session_id, &trim.archived);
        if !trim.archived.is_empty() && archive_path.is_none() {
            // Archival write/sync failed — preserve unmutated history rather than promising an unarchived copy.
            eprintln!(
                "api_engine: skipping context trim because archive append failed for {}",
                state.session_id
            );
            return Ok(false);
        }
        state.session.messages = staged;
        state.session.trim_count = state.session.trim_count.saturating_add(1);
        state.active_turn_start = trim.new_active_turn_start.min(state.session.messages.len());
        state.active_root_block_idx = trim.new_active_root_block_idx;
        // Only insert a synthetic boundary notice when messages were actually dropped; in-place
        // tool-output compaction already marks each compacted tool result inline with its archive
        // path, leaving `messages[0]` untouched for KV-cache reuse and strict role alternation.
        if trim.dropped_messages > 0 {
            let note = format_trim_note(&TrimReport {
                dropped_messages: trim.dropped_messages,
                compacted_outputs: trim.compacted_outputs,
                saved_chars: trim.saved_chars,
                archive_path,
            });
            let (insert_idx, added) = insert_trim_notice(
                &mut state.session.messages,
                self.cfg.protocol,
                &note,
                trim.pinned_root,
            );
            if added > 0 && insert_idx <= state.active_turn_start {
                state.active_turn_start = state
                    .active_turn_start
                    .saturating_add(added)
                    .min(state.session.messages.len());
            }
            state.session.adjust_turn_marks_after_trim(
                trim.front_dropped,
                trim.inner_cut_start,
                trim.inner_dropped,
                insert_idx,
                added,
            );
        }
        state.checkpoint(self.store)?;
        Ok(true)
    }

    /// Perform one tool-disabled wrap-up call (with a dedicated 20s grace window and KV-cache-
    /// preserving `ToolMode::DisabledKeepSchema`) when step or wall-clock budget expires so
    /// completed work is preserved and summarized instead of discarded.
    ///
    /// Returns `(reply_text, summary_succeeded)` so callers know whether unapplied steers were
    /// actually seen by a completed wrap-up step and can surface wrap-up failures explicitly.
    fn graceful_wrap_up(
        &self,
        url: &str,
        state: &mut TurnState<'_>,
        stop: BudgetStop,
        req: &TurnRequest<'_>,
        gov: &TurnGovernor<'_>,
    ) -> Result<(String, bool)> {
        let reason = match stop {
            BudgetStop::MaxSteps(n) => format!("step limit ({n} tool steps) reached"),
            BudgetStop::TurnDeadline(s) => format!("turn time budget ({s}s) reached"),
        };
        if self.cfg.wrap_up_grace.is_zero() {
            state.checkpoint(self.store)?;
            return Ok((
                format!(
                    "(turn stopped cleanly: {reason}; wrap-up disabled; session state was saved)"
                ),
                false,
            ));
        }
        let prompt = format!(
            "[harness] {reason}; tools are disabled for this final message. Briefly summarize what you completed, what remains, and any file paths or worker names."
        );
        let wrap_undo =
            append_steer_message(self.cfg.protocol, &mut state.session.messages, &prompt);
        state.checkpoint(self.store)?;

        let wrap_gov = gov.for_wrap_up(self.cfg.wrap_up_grace);
        Ok(
            match self.call_model_step(
                url,
                state.session_id,
                state.session,
                RequestOptions {
                    tool_mode: ToolMode::DisabledKeepSchema,
                    include_stream_usage: true,
                    active_turn_start: state.active_turn_start,
                    send_active_reasoning: true,
                    send_encrypted_reasoning: true,
                    prompt_cache_key: None,
                    send_images: true,
                    use_max_completion_tokens: false,
                    send_effort: true,
                    send_adaptive_thinking: true,
                    max_tokens_override: None,
                    omit_max_tokens: false,
                },
                req.on_delta,
                &wrap_gov,
                &mut state.stats.requests,
                None,
            ) {
                Ok(out) => {
                    // Always account for a returned model step's usage & served_model before judging
                    // whether its visible text is usable so api_calls / usage_complete stay honest.
                    state.stats.add_step(out.usage);
                    state.session.usage.record_step(out.usage);
                    if let Some(m) = out.served_model {
                        state.served_model = Some(m);
                    }
                    if !out.text.trim().is_empty() {
                        // Tools are disabled during wrap-up: sanitize away any provider-emitted
                        // tool_calls/tool_use blocks before persisting so no orphan ever lands on disk.
                        if !out.tool_calls.is_empty() {
                            if let Some(clean_msg) = strip_tool_calls_from_assistant_message(
                                self.cfg.protocol,
                                &out.assistant_message,
                                &out.text,
                                &out.thinking,
                            ) {
                                state.session.messages.push(clean_msg);
                            }
                        } else if out.has_assistant_content {
                            state.session.messages.push(out.assistant_message);
                        }
                        (out.text, true)
                    } else {
                        if let Some(op) = wrap_undo {
                            let mut u = vec![op];
                            rollback_steer_edits(&mut state.session.messages, &mut u);
                        }
                        (
                        format!("(turn stopped cleanly: {reason}; wrap-up summary returned empty; session state was saved)"),
                        false,
                    )
                    }
                }
                Err(err) => {
                    if let Some(op) = wrap_undo {
                        let mut u = vec![op];
                        rollback_steer_edits(&mut state.session.messages, &mut u);
                    }
                    (
                    format!(
                        "(turn stopped cleanly: {reason}; wrap-up summary failed: {}; session state was saved)",
                        truncate_chars(&err.to_string(), 160)
                    ),
                    false,
                )
                }
            },
        )
    }
}

/// Typed result of [`run_unified_turn`].
pub(super) struct UnifiedTurnOutput {
    pub(super) response: String,
    pub(super) served_model: Option<String>,
    pub(super) stats: TurnStepStats,
    pub(super) outcome: TurnOutcome,
    pub(super) applied_steers: usize,
}

/// Run one full user turn through the unified OpenAI/Anthropic step loop.
pub(super) fn run_unified_turn(
    rt: &TurnRuntime<'_>,
    session_id: &str,
    session: &mut StoredSession,
    active_turn_start: usize,
    active_root_block_idx: usize,
    req: &TurnRequest<'_>,
) -> Result<UnifiedTurnOutput> {
    let url = rt.cfg.endpoint_url();
    let gov = TurnGovernor::new(
        rt.cfg.turn_timeout,
        rt.cfg.max_tool_steps,
        req.poll_interrupt,
    );
    let mut state = TurnState {
        side_effects_executed: false,
        applied_steers: 0,
        session_id,
        session,
        active_turn_start,
        active_root_block_idx,
        stats: TurnStepStats::default(),
        served_model: None,
    };
    let mut empty_retries = 0usize;
    let mut max_tokens_retries = 0usize;
    let mut overflow_retries = 0usize;
    let mut next_retry = None;
    let mut time_warned = false;
    let mut output_allowance: usize = OUTPUT_ALLOWANCE_INITIAL_BYTES;
    let mut progress = TurnProgress::default();
    let mut completed_steps = 0usize;
    let mut reply_prefix = String::new();
    let mut completion_checked = false;
    let mut provisional_answer: Option<String> = None;
    let mut checkpoint_prompt_undo: Option<SteerUndo> = None;
    let mut unapplied_steers = 0usize;
    let mut steer_undo: Vec<SteerUndo> = Vec::new();
    let mut last_cutoff_note_undo: Option<SteerUndo> = None;

    state.checkpoint_ephemeral(rt.store)?;

    loop {
        // 1) Poll at step entry — honor BOTH Cancel AND Steer (never drop a step-entry steer).
        gov.poll_all();
        if gov.is_cancelled() {
            rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
            if let Some(op) = checkpoint_prompt_undo.take() {
                let mut u = vec![op];
                rollback_steer_edits(&mut state.session.messages, &mut u);
            }
            state.checkpoint(rt.store)?;
            return Ok(UnifiedTurnOutput {
                response: "(turn cancelled)".to_string(),
                served_model: state.served_model,
                stats: state.stats,
                outcome: TurnOutcome::Cancelled,
                applied_steers: state.applied_steers,
            });
        }
        let entry_steers = gov.take_steers();
        if !entry_steers.is_empty() {
            last_cutoff_note_undo = None;
            provisional_answer = None;
            checkpoint_prompt_undo = None;
            for s in entry_steers {
                if let Some(op) =
                    append_steer_message(rt.cfg.protocol, &mut state.session.messages, &s)
                {
                    steer_undo.push(op);
                }
                unapplied_steers += 1;
            }
            state.checkpoint(rt.store)?;
        }

        // 2) Check turn step & wall-clock budgets -> retain provisional answer if checkpointing,
        //    otherwise run graceful wrap-up instead of fatal discard.
        if let Some(stop) = gov.check_budget(completed_steps) {
            if let Some(prev) = provisional_answer.take() {
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                if let Some(op) = checkpoint_prompt_undo.take() {
                    let mut u = vec![op];
                    rollback_steer_edits(&mut state.session.messages, &mut u);
                }
                state.checkpoint(rt.store)?;
                return Ok(UnifiedTurnOutput {
                    response: prev,
                    served_model: state.served_model,
                    stats: state.stats,
                    outcome: TurnOutcome::Completed,
                    applied_steers: state.applied_steers,
                });
            }
            let (reply, wrap_ok) = rt.graceful_wrap_up(&url, &mut state, stop, req, &gov)?;
            if gov.is_cancelled() {
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                state.checkpoint(rt.store)?;
                return Ok(UnifiedTurnOutput {
                    response: "(turn cancelled)".to_string(),
                    served_model: state.served_model,
                    stats: state.stats,
                    outcome: TurnOutcome::Cancelled,
                    applied_steers: state.applied_steers,
                });
            }
            if wrap_ok {
                state.applied_steers += unapplied_steers;
                steer_undo.clear();
            } else {
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                state.checkpoint(rt.store)?;
            }
            return Ok(UnifiedTurnOutput {
                response: reply,
                served_model: state.served_model,
                stats: state.stats,
                outcome: TurnOutcome::BudgetStopped,
                applied_steers: state.applied_steers,
            });
        }

        // 3) Keep history & inline image payloads within budget (70% low-water-mark + archive).
        let eff_budget = rt.effective_history_budget(state.session);
        rt.enforce_context_budget(&mut state, eff_budget)?;
        if count_images_in_messages(&state.session.messages) > MAX_ACTIVE_INLINE_IMAGES {
            let evicted = evict_oldest_images_in_messages(
                &mut state.session.messages,
                MAX_ACTIVE_INLINE_IMAGES,
                "[earlier image omitted to keep request size bounded; re-call view_image if needed]",
            );
            if evicted > 0 {
                state.checkpoint(rt.store)?;
            }
        }

        // 4) Pure model call (complete SSE/JSON before executing any side-effecting tool).
        let prefixed_cb;
        let step_on_delta: Option<StreamCallback<'_>> =
            match (req.on_delta, reply_prefix.is_empty()) {
                (Some(cb), false) => {
                    let prefix_ref = &reply_prefix;
                    prefixed_cb = move |chunk: &str| {
                        let mut combined = String::with_capacity(prefix_ref.len() + chunk.len());
                        combined.push_str(prefix_ref);
                        combined.push_str(chunk);
                        cb(&combined);
                    };
                    Some(&prefixed_cb as StreamCallback<'_>)
                }
                (cb, _) => cb,
            };
        let step_out = match rt.call_model_step(
            &url,
            state.session_id,
            state.session,
            RequestOptions {
                tool_mode: ToolMode::Auto,
                include_stream_usage: true,
                active_turn_start: state.active_turn_start,
                send_active_reasoning: true,
                send_encrypted_reasoning: true,
                prompt_cache_key: None,
                send_images: true,
                use_max_completion_tokens: false,
                send_effort: true,
                send_adaptive_thinking: true,
                max_tokens_override: None,
                omit_max_tokens: false,
            },
            step_on_delta,
            &gov,
            &mut state.stats.requests,
            next_retry.take(),
        ) {
            Ok(out) => {
                state.applied_steers += unapplied_steers;
                unapplied_steers = 0;
                steer_undo.clear();
                checkpoint_prompt_undo = None;
                out
            }
            Err(err) if err.is_cancelled() && gov.is_cancelled() => {
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                if let Some(op) = checkpoint_prompt_undo.take() {
                    let mut u = vec![op];
                    rollback_steer_edits(&mut state.session.messages, &mut u);
                }
                state.checkpoint(rt.store)?;
                return Ok(UnifiedTurnOutput {
                    response: "(turn cancelled)".to_string(),
                    served_model: state.served_model,
                    stats: state.stats,
                    outcome: TurnOutcome::Cancelled,
                    applied_steers: state.applied_steers,
                });
            }
            Err(_err) if provisional_answer.is_some() => {
                let prev = provisional_answer.take().unwrap_or_default();
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                if let Some(op) = checkpoint_prompt_undo.take() {
                    let mut u = vec![op];
                    rollback_steer_edits(&mut state.session.messages, &mut u);
                }
                state.checkpoint(rt.store)?;
                return Ok(UnifiedTurnOutput {
                    response: prev,
                    served_model: state.served_model,
                    stats: state.stats,
                    outcome: TurnOutcome::Completed,
                    applied_steers: state.applied_steers,
                });
            }
            Err(err)
                if err.kind() == ErrorKind::Timeout
                    && !gov.is_cancelled()
                    && Instant::now() >= gov.deadline =>
            {
                let (wrap, wrap_ok) = rt.graceful_wrap_up(
                    &url,
                    &mut state,
                    BudgetStop::TurnDeadline(gov.turn_budget_secs),
                    req,
                    &gov,
                )?;
                if gov.is_cancelled() {
                    rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                    state.checkpoint(rt.store)?;
                    return Ok(UnifiedTurnOutput {
                        response: "(turn cancelled)".to_string(),
                        served_model: state.served_model,
                        stats: state.stats,
                        outcome: TurnOutcome::Cancelled,
                        applied_steers: state.applied_steers,
                    });
                }
                let reply = if reply_prefix.is_empty() {
                    wrap
                } else {
                    format!("{reply_prefix}\n\n{wrap}")
                };
                if wrap_ok {
                    state.applied_steers += unapplied_steers;
                    steer_undo.clear();
                } else {
                    rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                    state.checkpoint(rt.store)?;
                }
                return Ok(UnifiedTurnOutput {
                    response: reply,
                    served_model: state.served_model,
                    stats: state.stats,
                    outcome: TurnOutcome::BudgetStopped,
                    applied_steers: state.applied_steers,
                });
            }
            Err(err) if overflow_retries < 2 && is_context_overflow_err(&err.to_string()) => {
                let cur_chars = history_wire_char_len(
                    &state.session.messages,
                    rt.cfg.protocol,
                    state.active_turn_start,
                    rt.model_caps().active_reasoning,
                );
                let tighter = (cur_chars * 65 / 100).max(MIN_MAX_HISTORY_CHARS);
                if rt.enforce_context_budget(&mut state, tighter)? {
                    overflow_retries += 1;
                    next_retry = Some("context_overflow");
                    continue;
                }
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                state.checkpoint(rt.store)?;
                return Err(state.classify_error(err));
            }
            Err(err) => {
                rollback_steer_edits(&mut state.session.messages, &mut steer_undo);
                state.checkpoint(rt.store)?;
                return Err(state.classify_error(err));
            }
        };

        state.stats.add_step(step_out.usage);
        state.session.usage.record_step(step_out.usage);
        if let Some(m) = step_out.served_model {
            state.served_model = Some(m);
        }

        if step_out.stop_reason == StopReason::Refusal {
            let msg = if step_out.text.trim().is_empty() {
                "(response refused by provider safety policy)".to_string()
            } else {
                step_out.text
            };
            return Ok(UnifiedTurnOutput {
                response: msg,
                served_model: state.served_model,
                stats: state.stats,
                outcome: TurnOutcome::Refusal,
                applied_steers: state.applied_steers,
            });
        }

        // 5) Final assistant message (no tool calls), OR ANY max_tokens cutoff with tool calls
        //    (never dispatch a tool batch whose generation ended at finish_reason=length/max_tokens,
        //    even if the first tool call happened to close its JSON object, because later tool calls
        //    in the batch may have been truncated).
        let truncated_tool_batch =
            step_out.stop_reason == StopReason::MaxTokens && !step_out.tool_calls.is_empty();
        if step_out.tool_calls.is_empty() || truncated_tool_batch {
            if step_out.stop_reason == StopReason::MaxTokens
                && max_tokens_retries < MAX_TRUNCATED_RETRIES
            {
                max_tokens_retries += 1;
                if step_out.text.trim().is_empty() {
                    // Reasoning exhausted max_tokens before emitting any visible reply or tool call:
                    // avoid bloating history with a giant truncated CoT, replace ONLY a synthetic
                    // cutoff steer inserted by this loop (never a real user prompt matching text!),
                    // and hand off the final ~800 chars of thought so the model emits a short step.
                    if let Some(prev_op) = last_cutoff_note_undo.take() {
                        let mut undo = vec![prev_op];
                        rollback_steer_edits(&mut state.session.messages, &mut undo);
                    }
                    let tail = tail_chars(step_out.thinking.trim(), 800);
                    let limit_label = rt
                        .cfg
                        .max_tokens
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    let note = if tail.is_empty() {
                        format!(
                            "[harness] previous step hit max_tokens{limit_label} before emitting output. Continue with a shorter step."
                        )
                    } else {
                        format!(
                            "[harness] previous step hit max_tokens{limit_label} while reasoning before emitting output (ended with: \"...{tail}\"). Continue with a shorter step."
                        )
                    };
                    last_cutoff_note_undo =
                        append_steer_message(rt.cfg.protocol, &mut state.session.messages, &note);
                } else {
                    last_cutoff_note_undo = None;
                    reply_prefix.push_str(&step_out.text);
                    if truncated_tool_batch {
                        // Never persist discarded tool_calls/tool_use blocks without tool results!
                        if let Some(clean_msg) = strip_tool_calls_from_assistant_message(
                            rt.cfg.protocol,
                            &step_out.assistant_message,
                            &step_out.text,
                            &step_out.thinking,
                        ) {
                            state.session.messages.push(clean_msg);
                        }
                    } else if step_out.has_assistant_content {
                        state.session.messages.push(step_out.assistant_message);
                    }
                    let cont_note = if truncated_tool_batch {
                        "[harness] previous response was cut off at max_tokens while emitting a tool call (the truncated tool call was NOT executed); continue seamlessly with a shorter step or re-issue the tool call."
                    } else {
                        "[harness] previous response was cut off at max_tokens; continue seamlessly from where you left off without repeating earlier text (or call bash if work remains)."
                    };
                    append_steer_message(rt.cfg.protocol, &mut state.session.messages, cont_note);
                }
                state.checkpoint(rt.store)?;
                continue;
            }
            if step_out.text.trim().is_empty()
                && step_out.stop_reason != StopReason::MaxTokens
                && empty_retries < MAX_EMPTY_RETRIES
            {
                empty_retries += 1;
                continue;
            }
            let mut reply = if reply_prefix.is_empty() {
                step_out.text.clone()
            } else {
                let mut full = std::mem::take(&mut reply_prefix);
                full.push_str(&step_out.text);
                full
            };
            let mut final_outcome = TurnOutcome::Completed;
            if step_out.stop_reason == StopReason::MaxTokens {
                reply.push_str("\n\n[harness: response cut off at max_tokens limit]");
                final_outcome = TurnOutcome::MaxTokensTruncated;
            }
            if truncated_tool_batch {
                if let Some(clean_msg) = strip_tool_calls_from_assistant_message(
                    rt.cfg.protocol,
                    &step_out.assistant_message,
                    &step_out.text,
                    &step_out.thinking,
                ) {
                    state.session.messages.push(clean_msg);
                }
            } else if step_out.has_assistant_content {
                state.session.messages.push(step_out.assistant_message);
            }
            // Defense-in-depth: never silently drop a buffered steer on a final no-tool step.
            if !gov.is_cancelled() {
                let trailing_steers = gov.take_steers();
                if !trailing_steers.is_empty() {
                    provisional_answer = None;
                    for s in trailing_steers {
                        if let Some(op) =
                            append_steer_message(rt.cfg.protocol, &mut state.session.messages, &s)
                        {
                            steer_undo.push(op);
                        }
                        unapplied_steers += 1;
                    }
                    state.checkpoint(rt.store)?;
                    reply_prefix.clear();
                    continue;
                }
            }
            // Optional one-shot completion checkpoint: let the model review its own work once
            // before making the terminal reply irrevocable, preserving the provisional answer
            // if the review step fails or runs out of budget.
            let rem_for_check = gov.deadline.saturating_duration_since(Instant::now());
            let steps_left = rt.cfg.max_tool_steps.saturating_sub(completed_steps);
            if rt.cfg.completion_check == CompletionCheck::Once
                && !completion_checked
                && state.side_effects_executed
                && final_outcome == TurnOutcome::Completed
                && !reply.trim().is_empty()
                && !gov.is_cancelled()
                && steps_left > 0
                && rem_for_check >= Duration::from_secs(COMPLETION_CHECK_MIN_REMAINING_SECS)
            {
                completion_checked = true;
                provisional_answer = Some(reply);
                checkpoint_prompt_undo = append_steer_message(
                    rt.cfg.protocol,
                    &mut state.session.messages,
                    COMPLETION_CHECK_PROMPT,
                );
                state.checkpoint(rt.store)?;
                reply_prefix.clear();
                continue;
            }
            if reply.trim().is_empty() {
                if let Some(prev) = provisional_answer.take() {
                    reply = prev;
                }
            }
            return Ok(UnifiedTurnOutput {
                response: reply,
                served_model: state.served_model,
                stats: state.stats,
                outcome: final_outcome,
                applied_steers: state.applied_steers,
            });
        }
        max_tokens_retries = 0;
        last_cutoff_note_undo = None;
        reply_prefix.clear();
        provisional_answer = None;

        // Check for user cancel OR urgent live steer before spawning any side-effecting tools.
        // If an owner steer arrived while the model was thinking/streaming this tool call,
        // preempt the stale tool batch cleanly (before pushing assistant_message) and re-plan!
        gov.poll_all();
        if gov.is_cancelled() {
            state.checkpoint(rt.store)?;
            return Ok(UnifiedTurnOutput {
                response: "(turn cancelled)".to_string(),
                served_model: state.served_model,
                stats: state.stats,
                outcome: TurnOutcome::Cancelled,
                applied_steers: state.applied_steers,
            });
        }
        let pre_tool_steers = gov.take_steers();
        if !pre_tool_steers.is_empty() {
            for s in pre_tool_steers {
                if let Some(op) =
                    append_steer_message(rt.cfg.protocol, &mut state.session.messages, &s)
                {
                    steer_undo.push(op);
                }
                unapplied_steers += 1;
            }
            state.checkpoint(rt.store)?;
            continue;
        }

        // 6) Checkpoint assistant tool-call intent BEFORE running tools so crash/SIGKILL mid-tool
        //    is recorded on disk and healed cleanly by `repair_unpaired_tool_calls` on next boot.
        //    Mid-turn checkpoints use atomic rename without per-step fsync; full fsync runs on
        //    turn completion, cancellation, error, or budget stop.
        state.session.messages.push(step_out.assistant_message);
        state.checkpoint_ephemeral(rt.store)?;
        state.side_effects_executed = true;

        let batch_start_idx = progress.tasks.len();
        if let Some(on_progress) = req.on_progress {
            let step_num = completed_steps + 1;
            for (idx, tc) in step_out.tool_calls.iter().enumerate() {
                let title = summarize_tool_call(&tc.name, &tc.input);
                progress.tasks.push(ProgressTask {
                    id: format!("step-{step_num}-{idx}"),
                    title,
                    status: TaskStatus::InProgress,
                    details: None,
                    output: None,
                });
            }
            if let Some(active) = progress.tasks.get(batch_start_idx) {
                let done = progress
                    .tasks
                    .iter()
                    .filter(|t| t.status == TaskStatus::Complete)
                    .count();
                let total = progress.tasks.len();
                progress.title = Some(if done > 0 {
                    format!("{done}/{total} complete · {}", active.title)
                } else {
                    active.title.clone()
                });
            }
            on_progress(&progress);
        }

        let tool_ctx = ToolContext {
            turn_deadline: gov.deadline,
            cancelled: &gov.cancelled,
            vision_supported: rt.model_caps().vision,
        };
        // Apply the carry-forward allowance in call order, regardless of completion order.
        let mut outputs: Vec<_> =
            run_tools_with_cancel_watch(&step_out.tool_calls, req, &rt.cfg.layout, &tool_ctx, &gov)
                .into_iter()
                .map(|execution| render_tool_output(execution, &mut output_allowance))
                .collect();

        if let Some(on_progress) = req.on_progress {
            for (idx, task) in progress.tasks.iter_mut().skip(batch_start_idx).enumerate() {
                task.status = if outputs.get(idx).is_some_and(|o| o.is_error) {
                    TaskStatus::Error
                } else {
                    TaskStatus::Complete
                };
            }
            let done = progress
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Complete)
                .count();
            let total = progress.tasks.len();
            progress.title = Some(format!("{done}/{total} complete"));
            on_progress(&progress);
        }

        completed_steps += 1;

        gov.poll_all();
        let cancelled_after_tools = gov.is_cancelled();
        let (post_steer_count, combined_steer) = if cancelled_after_tools {
            (0usize, None)
        } else {
            let post_steers = gov.take_steers();
            let count = post_steers.len();
            let combined = (!post_steers.is_empty()).then(|| post_steers.join("\n\n"));
            (count, combined)
        };

        // Resource signal on longer or context-heavy turns (0 overhead on quick 1-3 step turns):
        // compute context % AFTER counting the newly produced tool outputs so budget awareness
        // reflects the actual next-step payload rather than lagging by one step.
        let elapsed_secs = gov.started.elapsed().as_secs();
        let existing_chars = history_wire_char_len(
            &state.session.messages,
            rt.cfg.protocol,
            state.active_turn_start,
            rt.model_caps().active_reasoning,
        );
        let new_out_chars: usize = outputs
            .iter()
            .map(|o| {
                o.text
                    .len()
                    .saturating_add(if o.image.is_some() {
                        IMAGE_BUDGET_CHARS
                    } else {
                        0
                    })
                    .saturating_add(64)
            })
            .sum();
        let cur_chars = existing_chars.saturating_add(new_out_chars);
        let ctx_pct = (cur_chars.saturating_mul(100)) / eff_budget.max(1);
        let remaining_steps = rt.cfg.max_tool_steps.saturating_sub(completed_steps);
        let rem_secs = gov
            .deadline
            .saturating_duration_since(Instant::now())
            .as_secs();
        if !cancelled_after_tools
            && (completed_steps >= BUDGET_SIGNAL_MIN_STEPS
                || elapsed_secs >= BUDGET_SIGNAL_MIN_ELAPSED_SECS
                || ctx_pct >= BUDGET_SIGNAL_MIN_CTX_PCT)
        {
            if let Some(last_out) = outputs.last_mut() {
                if !last_out.text.is_empty() && !last_out.text.ends_with('\n') {
                    last_out.text.push('\n');
                }
                if ctx_pct >= BUDGET_SIGNAL_MIN_CTX_PCT {
                    last_out.text.push_str(&format!(
                        "[remaining: {rem_secs}s | {remaining_steps} tool rounds | ctx {ctx_pct}%]"
                    ));
                } else {
                    last_out.text.push_str(&format!(
                        "[remaining: {rem_secs}s | {remaining_steps} tool rounds]"
                    ));
                }
            }
        }

        let mut note_parts: Vec<String> = Vec::new();
        if step_out.stop_reason == StopReason::MaxTokens {
            note_parts
                .push("[harness] previous assistant response was cut off at max_tokens".into());
        }
        if !cancelled_after_tools && remaining_steps > 0 && remaining_steps <= 2 {
            note_parts.push(format!(
                "[harness] {remaining_steps} tool step(s) left before wrap-up"
            ));
        }
        let low_time_warn_secs = (gov.turn_budget_secs / 12).clamp(20, LOW_TIME_WARN_SECS);
        if !cancelled_after_tools
            && !time_warned
            && gov.turn_budget_secs >= MIN_BUDGET_FOR_TIME_WARN_SECS
            && rem_secs > 0
            && rem_secs <= low_time_warn_secs
        {
            time_warned = true;
            note_parts.push(format!(
                "[harness] ~{rem_secs}s remaining; ensure required outputs are written to disk and verified."
            ));
        }
        // Inline harness warnings directly into the last tool output rather than pushing a
        // synthetic mid-turn `role: "user"` message, which breaks KV prompt caching and resets
        // active-turn reasoning on OpenAI-compatible reasoning models (DeepSeek, xAI, etc.).
        let note = if note_parts.is_empty() {
            None
        } else {
            let joined = note_parts.join("\n");
            if let Some(last_out) = outputs.last_mut() {
                if !last_out.text.is_empty() && !last_out.text.ends_with('\n') {
                    last_out.text.push('\n');
                }
                last_out.text.push_str(&joined);
                None
            } else {
                Some(joined)
            }
        };

        let post_steer_undo = append_tool_results(
            rt.cfg.protocol,
            &mut state.session.messages,
            &step_out.tool_calls,
            outputs,
            combined_steer,
            note,
        );
        if let Some(op) = post_steer_undo {
            unapplied_steers += post_steer_count;
            steer_undo.push(op);
        }

        if cancelled_after_tools {
            state.checkpoint(rt.store)?;
            return Ok(UnifiedTurnOutput {
                response: "(turn cancelled)".to_string(),
                served_model: state.served_model,
                stats: state.stats,
                outcome: TurnOutcome::Cancelled,
                applied_steers: state.applied_steers,
            });
        }
        state.checkpoint_ephemeral(rt.store)?;
    }
}

const MAX_ACTIVE_ERR_BODY_READERS: usize = 8;

static ACTIVE_ERR_BODY_READERS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

struct ErrBodyReaderGuard;

impl Drop for ErrBodyReaderGuard {
    fn drop(&mut self) {
        ACTIVE_ERR_BODY_READERS.fetch_sub(1, Ordering::AcqRel);
    }
}

enum ErrorBodyReadErr {
    Cancelled,
    Deadline,
    Io(String, io::Error),
}

fn read_bounded_error_body(
    resp: ureq::Response,
    limit: usize,
    gov: &TurnGovernor<'_>,
) -> std::result::Result<String, ErrorBodyReadErr> {
    use std::sync::mpsc::{self, RecvTimeoutError};

    // Bound detached error-body reader threads so repeated stalled HTTP 4xx/5xx cancellations
    // cannot accumulate unbounded background threads while waiting on peer socket close.
    let prev = ACTIVE_ERR_BODY_READERS.fetch_add(1, Ordering::AcqRel);
    if prev >= MAX_ACTIVE_ERR_BODY_READERS {
        ACTIVE_ERR_BODY_READERS.fetch_sub(1, Ordering::AcqRel);
        return Ok("(error body omitted: reader pool saturated)".to_string());
    }
    let guard = ErrBodyReaderGuard;

    let (tx, rx) = mpsc::sync_channel::<std::result::Result<Vec<u8>, io::Error>>(4);
    let spawn_res = thread::Builder::new()
        .name("api-err-body".into())
        .spawn(move || {
            let _guard = guard;
            let mut reader = resp.into_reader().take(limit as u64);
            let mut chunk = [0u8; 2048];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(Ok(chunk[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        break;
                    }
                }
            }
        });
    if let Err(err) = spawn_res {
        return Err(ErrorBodyReadErr::Io(String::new(), err));
    }

    let mut buf = Vec::new();
    loop {
        gov.poll_cancel_only();
        if gov.is_cancelled() {
            return Err(ErrorBodyReadErr::Cancelled);
        }
        let rem = gov.deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(ErrorBodyReadErr::Deadline);
        }
        let wait = rem.min(CANCEL_WATCH_POLL);
        match rx.recv_timeout(wait) {
            Ok(Ok(bytes)) => buf.extend_from_slice(&bytes),
            Ok(Err(err)) => {
                return Err(ErrorBodyReadErr::Io(
                    String::from_utf8_lossy(&buf).into_owned(),
                    err,
                ));
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Parse numeric seconds (`"12.5"`) or Go-style durations (`"500ms"`, `"14.2s"`, `"1m5s"`)
/// into milliseconds, rejecting invalid or epoch-sized (> 1h) numeric values.
fn parse_duration_header_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(secs) = s.parse::<f64>() {
        if secs.is_finite() && (0.0..=3_600.0).contains(&secs) {
            return Some((secs * 1_000.0).ceil() as u64);
        }
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut total_ms = 0.0f64;
    let mut any = false;
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let mult = match &s[unit_start..i] {
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            _ => return None,
        };
        total_ms += val * mult;
        any = true;
    }
    if any && total_ms.is_finite() && total_ms <= 3_600_000.0 {
        Some(total_ms.ceil() as u64)
    } else {
        None
    }
}

fn parse_retry_after_ms(resp: &ureq::Response) -> Option<u64> {
    if let Some(ms) = resp
        .header("retry-after-ms")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
    {
        return Some(ms.round() as u64);
    }
    if let Some(ms) = resp
        .header("retry-after")
        .and_then(parse_duration_header_ms)
    {
        return Some(ms);
    }
    [
        "x-ratelimit-reset-tokens-minute",
        "x-ratelimit-reset-tokens",
        "x-ratelimit-reset-requests-minute",
        "x-ratelimit-reset-requests",
    ]
    .into_iter()
    .filter_map(|hdr| resp.header(hdr).and_then(parse_duration_header_ms))
    .max()
}

/// Apply ±25% deterministic jitter to exponential backoff waits to prevent thundering herds.
fn jitter_backoff_ms(base_ms: u64, attempt: usize) -> u64 {
    let seed = format!("{}:{}", now_ms(), attempt);
    let h = fnv1a_u64(&seed);
    // Map to 75..=125 percent
    let pct = 75 + (h % 51);
    base_ms.saturating_mul(pct) / 100
}

fn is_transient_transport(tr: &ureq::Transport) -> bool {
    !matches!(
        tr.kind(),
        ureq::ErrorKind::InvalidUrl
            | ureq::ErrorKind::UnknownScheme
            | ureq::ErrorKind::TooManyRedirects
            | ureq::ErrorKind::BadStatus
            | ureq::ErrorKind::BadHeader
            | ureq::ErrorKind::InsecureRequestHttpsOnly
    )
}

fn is_timeout_transport(tr: &ureq::Transport) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(tr);
    while let Some(err) = cur {
        if let Some(io_err) = err.downcast_ref::<io::Error>() {
            if matches!(
                io_err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) {
                return true;
            }
        }
        cur = err.source();
    }
    tr.to_string().to_ascii_lowercase().contains("timed out")
}

fn tail_chars(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let start = s.ceil_char_boundary(s.len() - max_bytes);
    &s[start..]
}

fn is_context_overflow_err(err: &str) -> bool {
    if !err.contains("API HTTP 400")
        && !err.contains("API HTTP 413")
        && !err.contains("API HTTP 422")
    {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    lower.contains("context_length")
        || lower.contains("maximum context")
        || lower.contains("too many tokens")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("exceeds the maximum")
        || lower.contains("max_prompt_tokens")
        || lower.contains("token limit")
        || lower.contains("context window")
}

/// True when the error explicitly indicates the model/endpoint does not support vision at all.
fn is_vision_unsupported_err(lower: &str) -> bool {
    let unsupported_hint = lower.contains("not support")
        || lower.contains("unsupported")
        || lower.contains("does not")
        || lower.contains("cannot")
        || lower.contains("not allowed")
        || lower.contains("unknown")
        || lower.contains("invalid type");
    ((lower.contains("multimodal") || lower.contains("vision")) && unsupported_hint)
        || (lower.contains("image_url") && unsupported_hint)
        || (lower.contains("image")
            && (lower.contains("not support") || lower.contains("unsupported")))
}

/// True when a multi-image request hit a provider 400/422 that may be an image count/size limit
/// (including terse `"Invalid request parameters"` responses from OpenAI-compatible gateways).
fn is_possible_multi_image_err(lower: &str) -> bool {
    lower.contains("image")
        || lower.contains("invalid request parameter")
        || lower.contains("too many")
        || lower.contains("payload")
        || lower.contains("dimension")
        || lower.contains("pixel")
}

/// True when a single-image payload failed due to image dimensions, encoding, or size (not model capability).
fn is_image_payload_err(lower: &str) -> bool {
    lower.contains("image")
        && (lower.contains("invalid")
            || lower.contains("dimension")
            || lower.contains("pixel")
            || lower.contains("too large")
            || lower.contains("could not process")
            || lower.contains("decode"))
}

struct NotifyOnDrop<'a>(&'a (Mutex<bool>, Condvar));
impl Drop for NotifyOnDrop<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = self.0;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}

/// All text results, including failed commands, consume the next request's context.
fn render_tool_output(execution: ToolExecution, allowance: &mut usize) -> ToolOutput {
    let out = execution.render((*allowance).max(OUTPUT_ALLOWANCE_CREDIT_BYTES));
    if out.image.is_none() {
        *allowance = allowance
            .saturating_sub(out.text.len())
            .saturating_add(OUTPUT_ALLOWANCE_CREDIT_BYTES)
            .min(OUTPUT_ALLOWANCE_MAX_BYTES);
    }
    out
}

fn run_tools_with_cancel_watch(
    calls: &[crate::api_engine::wire::ToolCall],
    req: &TurnRequest<'_>,
    layout: &crate::store::Layout,
    tool_ctx: &ToolContext<'_>,
    gov: &TurnGovernor<'_>,
) -> Vec<ToolExecution> {
    if req.poll_interrupt.is_none() {
        return execute_tool_batch(calls, req, layout, tool_ctx);
    }
    let tools_done = (Mutex::new(false), Condvar::new());
    thread::scope(|scope| {
        let _watcher = scope.spawn(|| {
            let (lock, cvar) = &tools_done;
            let mut done = lock.lock().expect("tools_done lock poisoned");
            while !*done && !gov.is_cancelled() {
                let (guard, _) = cvar
                    .wait_timeout(done, CANCEL_WATCH_POLL)
                    .expect("tools_done cvar poisoned");
                done = guard;
                if !*done {
                    drop(done);
                    gov.poll_cancel_only();
                    done = lock.lock().expect("tools_done lock poisoned");
                }
            }
        });
        let _notify = NotifyOnDrop(&tools_done);
        execute_tool_batch(calls, req, layout, tool_ctx)
    })
}

const MAX_TOOL_TITLE_CHARS: usize = 76;

/// Produce a short, human-readable, secret-safe progress label for one model tool call.
fn summarize_tool_call(name: &str, input: &Value) -> String {
    match name {
        "view_image" => {
            let file = input
                .get("path")
                .and_then(Value::as_str)
                .and_then(|p| std::path::Path::new(p).file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("image");
            compact_title(&format!("Inspect {file}"), MAX_TOOL_TITLE_CHARS)
        }
        "bash" => {
            let raw = input
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            summarize_shell_command(raw)
        }
        other => compact_title(&format!("Run {other}"), MAX_TOOL_TITLE_CHARS),
    }
}

fn summarize_shell_command(raw: &str) -> String {
    // Pick the first non-empty, non-comment line and strip leading `cd ... &&` / `set -...` setup.
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("");
    let mut cmd = first_line;
    for _ in 0..3 {
        if let Some((_, rest)) = cmd.split_once("&&") {
            let head = cmd.split_once("&&").map_or("", |(h, _)| h.trim());
            if head.starts_with("cd ") || head.starts_with("set ") || head.starts_with("export ") {
                cmd = rest.trim();
                continue;
            }
        }
        break;
    }
    if let Some((before_heredoc, _)) = cmd.split_once("<<") {
        cmd = before_heredoc.trim();
    }
    let collapsed: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Run shell command".to_string();
    }
    let upper = collapsed.to_ascii_uppercase();
    let looks_sensitive = upper.contains("TOKEN=")
        || upper.contains("API_KEY=")
        || upper.contains("SECRET=")
        || upper.contains("PASSWORD=")
        || upper.contains("AUTHORIZATION:")
        || upper.contains("BEARER ");
    if looks_sensitive {
        let prog = collapsed
            .split_whitespace()
            .find(|tok| !tok.contains('='))
            .unwrap_or("command");
        return compact_title(&format!("Run {prog}"), MAX_TOOL_TITLE_CHARS);
    }
    let first_tok = collapsed.split_whitespace().next().unwrap_or("");
    let label = match first_tok {
        "rg" | "grep" | "ag" | "fd" | "find" => format!("Search: {collapsed}"),
        "cat" | "head" | "tail" | "sed" | "nl" => format!("Read: {collapsed}"),
        _ => format!("Run {collapsed}"),
    };
    compact_title(&label, MAX_TOOL_TITLE_CHARS)
}

fn compact_title(text: &str, max_chars: usize) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = clean.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod output_allowance_tests {
    use super::*;

    #[test]
    fn failed_results_debit_the_initial_and_subsequent_allowances() {
        let mut allowance = OUTPUT_ALLOWANCE_INITIAL_BYTES;
        for expected in [
            OUTPUT_ALLOWANCE_INITIAL_BYTES,
            OUTPUT_ALLOWANCE_CREDIT_BYTES,
        ] {
            let detail = format!("error: {}", "x".repeat(OUTPUT_ALLOWANCE_MAX_BYTES));
            let failed = ToolExecution::Ready(ToolOutput::error(detail));
            let out = render_tool_output(failed, &mut allowance);
            assert!(out.is_error && out.text.starts_with("error: "));
            assert_eq!(out.text.len(), expected);
            assert_eq!(allowance, OUTPUT_ALLOWANCE_CREDIT_BYTES);
        }
    }
}
