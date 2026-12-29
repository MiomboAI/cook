//! Native Rust direct-API engine for OpenAI-compatible and Anthropic-compatible endpoints.
//!
//! Minimalist modular layout:
//! - `wire`: Pure OpenAI Chat Completions & Anthropic Messages codecs (SSE & JSON), single-source
//!   tool schemas, and exact inclusive/exclusive token-usage accounting
//! - `session`: Single-owner `SessionStore`, bounded LRU cache, per-step atomic checkpoints, crash
//!   repair for unpaired tool calls, and 70% low-water-mark trimming with `.archive.jsonl` archival
//! - `tools`: Bounded parallel tool waves (`bash`, `view_image`), true-tail
//!   file output spooling (up to 32 MiB), cancel-aware process-group execution, and in-process `ctl`
//! - `turn`: Unified straight-line step loop (`call model -> run waves -> checkpoint`),
//!   `TurnGovernor` (deadlines, steps, lossless steering, cancel), and graceful wrap-up on limits

mod session;
mod tools;
mod turn;
mod wire;

use crate::engine::{Engine, TurnRequest, TurnResult};
use crate::error::{Error, Result};
use crate::store::{next_id, sanitize_endpoint_url, Layout};
use serde_json::{json, Value};
use session::SessionStore;
use std::fmt;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use turn::{run_unified_turn, TurnRuntime};
use wire::{push_user_message, SteerUndo};

const DEFAULT_OPENAI_BASE: &str = "https://api.openai.com/v1";
const DEFAULT_ANTHROPIC_BASE: &str = "https://api.anthropic.com/v1";
const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-5-5";
/// Default completion token cap for Anthropic Messages API (which requires `max_tokens`).
/// Sized at 32,768 because adaptive thinking tokens share the `max_tokens` output ceiling;
/// endpoints with a lower cap automatically fall back to `FALLBACK_ANTHROPIC_MAX_TOKENS` on 400/422.
pub(super) const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 32_768;
pub(super) const FALLBACK_ANTHROPIC_MAX_TOKENS: u32 = 16_384;
const DEFAULT_MAX_TOOL_STEPS: usize = 120;
/// Conservative fallback stored session history character budget (~160k tokens at ~4 chars/token)
/// for unknown or smaller-context endpoints.
const DEFAULT_MAX_HISTORY_CHARS: usize = 640_000;
/// History character budget (~300k tokens) for large-context (256k–400k) frontier models.
const HISTORY_CHARS_LARGE_CTX: usize = 1_200_000;
/// History character budget (~700k tokens) for 1M-context frontier models so long multi-step turns
/// keep provider KV prefix caches hot instead of compacting prematurely at ~120k tokens.
const HISTORY_CHARS_MILLION_CTX: usize = 2_800_000;
/// Minimum allowed `COOK_MAX_HISTORY_CHARS` floor so multi-turn context stays coherent.
pub(super) const MIN_MAX_HISTORY_CHARS: usize = 4_000;
const DEFAULT_HTTP_TIMEOUT_MS: u64 = 600_000;
/// Default per-read socket idle timeout so a silently stalled HTTP/SSE stream triggers
/// Cook's transport/stream retry cleanly instead of burning an entire turn deadline.
const DEFAULT_HTTP_IDLE_TIMEOUT_MS: u64 = 120_000;
const MIN_AUTO_IDLE_TIMEOUT_SECS: u64 = 30;
const DEFAULT_TURN_TIMEOUT_SECS: u64 = 900;
const DEFAULT_WRAP_UP_GRACE_SECS: u64 = 20;

/// Supported direct wire protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiProtocol {
    /// OpenAI Chat Completions compatible (`/chat/completions` — OpenAI, Z.ai, Cerebras,
    /// Fireworks, DeepSeek, Groq, xAI, Moonshot, OpenRouter, Ollama, vLLM, etc.).
    OpenAi,
    /// OpenAI Responses API (`/responses` — GPT-6 / reasoning models requiring encrypted
    /// reasoning replay and native flat function tools with `store: false`).
    OpenAiResponses,
    /// Anthropic Messages compatible (`/v1/messages` — Anthropic, Z.ai Anthropic, Qwen, proxies).
    Anthropic,
}

impl ApiProtocol {
    /// Parse a CLI/env engine name (`"openai"`, `"openai-responses"`, `"responses"`, `"anthropic"`).
    #[must_use]
    pub fn from_engine_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "openai" => Some(Self::OpenAi),
            "openai-responses" | "openai_responses" | "responses" => Some(Self::OpenAiResponses),
            "anthropic" => Some(Self::Anthropic),
            _ => None,
        }
    }

    /// Canonical engine identifier for config, CLI, and introspection.
    #[must_use]
    pub const fn as_engine_name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenAiResponses => "openai-responses",
            Self::Anthropic => "anthropic",
        }
    }
}

fn default_max_history_chars_for_model(model: &str) -> usize {
    let lower = model.trim().to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or(&lower);
    if leaf.contains("deepseek-flash")
        || leaf.contains("gemini")
        || leaf.contains("claude-opus-5")
        || leaf.contains("claude-sonnet-5")
        || leaf.contains("claude-opus-4-6")
        || leaf.contains("claude-sonnet-4-6")
        || leaf.contains("qwen")
    {
        HISTORY_CHARS_MILLION_CTX
    } else if leaf.contains("gpt-6")
        || leaf.contains("gpt-5")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.contains("kimi")
        || leaf.contains("glm")
        || leaf.contains("grok")
        || leaf.contains("muse")
        || leaf.contains("deepseek")
        || leaf.contains("claude")
    {
        HISTORY_CHARS_LARGE_CTX
    } else {
        DEFAULT_MAX_HISTORY_CHARS
    }
}

fn normalize_service_tier(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("standard")
        || trimmed.eq_ignore_ascii_case("disabled")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Static configuration for [`ApiEngine`].
#[derive(Clone)]
pub struct ApiConfig {
    /// Wire protocol (`OpenAi` or `Anthropic`).
    pub protocol: ApiProtocol,
    /// Base URL (e.g. `https://api.openai.com/v1` or `https://api.anthropic.com`) or full endpoint URL.
    pub base_url: String,
    /// Bearer or `x-api-key` credential (never printed in `Debug` output).
    pub api_key: String,
    /// Model identifier passed verbatim to the provider.
    pub model: String,
    /// Optional reasoning effort (`none`, `low`, `medium`, `high`, etc.).
    pub effort: Option<String>,
    /// Optional provider service tier (`default`, `fast`, `flex`, `priority`).
    pub service_tier: Option<String>,
    /// Optional maximum completion tokens per API call (`None` omits `max_tokens` on OpenAI so
    /// providers use the model's native output ceiling; Anthropic always requires a value and
    /// defaults to 16,384).
    pub max_tokens: Option<u32>,
    /// Maximum tool-call loop iterations per user turn before graceful wrap-up.
    pub max_tool_steps: usize,
    /// Maximum stored history character budget per session before 70% low-water-mark trimming.
    pub max_history_chars: usize,
    /// Per-request overall HTTP timeout.
    pub http_timeout: Duration,
    /// Per-read socket & semantic content idle timeout (triggers retry on silent or keepalive-only stalls).
    pub http_idle_timeout: Duration,
    /// Optional opt-in cap on pre-actionable streaming (before first text/tool call) on attempt 0
    /// (`None` or `Some(Duration::ZERO)` = disabled).
    pub pre_action_timeout: Option<Duration>,
    /// Wall-clock deadline for one complete user turn (also bounds `bash` `timeout_secs`).
    pub turn_timeout: Duration,
    /// Grace window for the final tool-disabled wrap-up summary when turn limits expire
    /// (`Duration::ZERO` disables wrap-up so headless benchmarks preserve full budget for work).
    pub wrap_up_grace: Duration,
    /// Instance layout (used for `state/sessions/` and the in-process `cook ctl` fast-path).
    pub layout: Layout,
}

impl fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiConfig")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("service_tier", &self.service_tier)
            .field("max_tokens", &self.max_tokens)
            .field("max_tool_steps", &self.max_tool_steps)
            .field("max_history_chars", &self.max_history_chars)
            .field("http_idle_timeout", &self.http_idle_timeout)
            .field("pre_action_timeout", &self.pre_action_timeout)
            .field("turn_timeout", &self.turn_timeout)
            .field("wrap_up_grace", &self.wrap_up_grace)
            .field("root", &self.layout.root())
            .finish()
    }
}

impl ApiConfig {
    /// Build a minimal configuration with sensible defaults for tests or programmatic use.
    #[must_use]
    pub fn new(
        protocol: ApiProtocol,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        layout: Layout,
    ) -> Self {
        let model = model.into();
        let max_history_chars = default_max_history_chars_for_model(&model);
        Self {
            protocol,
            base_url: base_url.into(),
            api_key: api_key.into(),
            model,
            effort: None,
            service_tier: None,
            max_tokens: match protocol {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => None,
                ApiProtocol::Anthropic => Some(DEFAULT_ANTHROPIC_MAX_TOKENS),
            },
            max_tool_steps: DEFAULT_MAX_TOOL_STEPS,
            max_history_chars,
            http_timeout: Duration::from_millis(DEFAULT_HTTP_TIMEOUT_MS),
            http_idle_timeout: Duration::from_millis(DEFAULT_HTTP_IDLE_TIMEOUT_MS),
            pre_action_timeout: None,
            turn_timeout: Duration::from_secs(DEFAULT_TURN_TIMEOUT_SECS),
            wrap_up_grace: Duration::from_secs(DEFAULT_WRAP_UP_GRACE_SECS),
            layout,
        }
    }

    /// Load configuration for `protocol` from process environment variables.
    ///
    /// # Errors
    ///
    /// Returns an error if the API key or required model is missing.
    pub fn from_env(layout: &Layout, protocol: ApiProtocol) -> Result<Self> {
        Self::from_env_with_scope(layout, protocol, false)
    }

    /// Load optional 1-hop fallback configuration for `protocol` using `COOK_FALLBACK_*` keys
    /// (falling back to provider-standard `OPENAI_*` / `ANTHROPIC_*` env vars when unset).
    ///
    /// # Errors
    ///
    /// Returns an error if the API key or required model is missing.
    pub fn from_fallback_env(layout: &Layout, protocol: ApiProtocol) -> Result<Self> {
        Self::from_env_with_scope(layout, protocol, true)
    }

    /// Resolve a native direct-API configuration for a per-thread override (`protocol`, optional
    /// `api_url`, optional `.env` key variable `api_key_env`, and optional `model`).
    ///
    /// Uses provider-specific env vars (`OPENAI_*` vs `ANTHROPIC_*`) before falling back to
    /// `COOK_API_KEY`/`COOK_API_URL` so switching a thread from OpenAI to Anthropic (or vice versa)
    /// never accidentally sends one provider's key or base URL to another provider.
    ///
    /// # Errors
    ///
    /// Returns an error if the required API key or model cannot be resolved.
    pub fn from_thread_overrides(
        layout: &Layout,
        protocol: ApiProtocol,
        api_url: Option<&str>,
        api_key_env: Option<&str>,
        model: Option<&str>,
    ) -> Result<Self> {
        let lookup = |keys: &[&str]| -> Option<String> { layout.resolve_env(keys) };
        let eng_name = protocol.as_engine_name();
        let has_custom_endpoint = api_url.is_some_and(|s| !s.trim().is_empty())
            || api_key_env.is_some_and(|s| !s.trim().is_empty());
        let same_provider_as_default = !has_custom_endpoint
            && lookup(&["COOK_ENGINE"])
                .and_then(|raw| ApiProtocol::from_engine_name(&raw))
                .is_some_and(|p| {
                    matches!(
                        (p, protocol),
                        (ApiProtocol::Anthropic, ApiProtocol::Anthropic)
                            | (
                                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses,
                                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses,
                            )
                    )
                });
        let base_url = if let Some(url) = api_url.map(str::trim).filter(|s| !s.is_empty()) {
            url.to_string()
        } else {
            match protocol {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => if same_provider_as_default {
                    lookup(&["COOK_API_URL", "OPENAI_BASE_URL"])
                } else {
                    lookup(&["OPENAI_BASE_URL"])
                }
                .unwrap_or_else(|| DEFAULT_OPENAI_BASE.to_string()),
                ApiProtocol::Anthropic => if same_provider_as_default {
                    lookup(&["COOK_API_URL", "ANTHROPIC_BASE_URL"])
                } else {
                    lookup(&["ANTHROPIC_BASE_URL"])
                }
                .unwrap_or_else(|| DEFAULT_ANTHROPIC_BASE.to_string()),
            }
        };
        let api_key = if let Some(key_var) = api_key_env.map(str::trim).filter(|s| !s.is_empty()) {
            lookup(&[key_var]).ok_or_else(|| {
                Error::msg(format!(
                    "thread api_key_env={key_var:?} is not set in environment or .env"
                ))
            })?
        } else {
            match protocol {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                    let keys: &[&str] = if same_provider_as_default {
                        &["COOK_API_KEY", "OPENAI_API_KEY"]
                    } else {
                        &["OPENAI_API_KEY"]
                    };
                    lookup(keys).ok_or_else(|| {
                        Error::msg(format!(
                            "thread engine={eng_name} requires OPENAI_API_KEY (or set --api-key-env <VAR>)"
                        ))
                    })?
                }
                ApiProtocol::Anthropic => {
                    let keys: &[&str] = if same_provider_as_default {
                        &["COOK_API_KEY", "ANTHROPIC_API_KEY"]
                    } else {
                        &["ANTHROPIC_API_KEY"]
                    };
                    lookup(keys).ok_or_else(|| {
                        Error::msg(
                            "thread engine=anthropic requires ANTHROPIC_API_KEY (or set --api-key-env <VAR>)",
                        )
                    })?
                }
            }
        };
        // Prefer provider env defaults for the cached engine base so another thread sharing the
        // same (protocol, api_url, api_key_env) pool never inherits a sibling thread's --model.
        // Per-thread --model is always enforced per-turn via TurnRequest.env (COOK_MODEL).
        let provider_default_model = if has_custom_endpoint {
            None
        } else {
            match protocol {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                    let keys: &[&str] = if same_provider_as_default {
                        &["COOK_MODEL", "OPENAI_MODEL"]
                    } else {
                        &["OPENAI_MODEL"]
                    };
                    lookup(keys)
                }
                ApiProtocol::Anthropic => {
                    let keys: &[&str] = if same_provider_as_default {
                        &["COOK_MODEL", "ANTHROPIC_MODEL"]
                    } else {
                        &["ANTHROPIC_MODEL"]
                    };
                    Some(lookup(keys).unwrap_or_else(|| DEFAULT_ANTHROPIC_MODEL.to_string()))
                }
            }
        };
        let resolved_model = provider_default_model
            .or_else(|| {
                model
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .ok_or_else(|| {
                Error::msg(format!(
                    "thread engine={eng_name} requires --model <id> (or provider default model env)"
                ))
            })?;

        let mut cfg = Self::from_lookup(layout, protocol, false, |keys| {
            if keys.contains(&"COOK_API_KEY") {
                return Some(api_key.clone());
            }
            if keys.contains(&"COOK_API_URL") {
                return Some(base_url.clone());
            }
            if keys.contains(&"COOK_MODEL") {
                return Some(resolved_model.clone());
            }
            if !same_provider_as_default && keys.contains(&"COOK_EFFORT") {
                return None;
            }
            if !same_provider_as_default && keys.contains(&"COOK_SERVICE_TIER") {
                return None;
            }
            lookup(keys)
        })?;
        cfg.base_url = base_url;
        cfg.api_key = api_key;
        cfg.model = resolved_model;
        Ok(cfg)
    }

    fn from_env_with_scope(layout: &Layout, protocol: ApiProtocol, fallback: bool) -> Result<Self> {
        Self::from_lookup(layout, protocol, fallback, env_first)
    }

    /// Pure single-source-of-truth config resolver shared identically by runtime boot and `ctl check`.
    ///
    /// # Errors
    ///
    /// Returns an error if required API key or model settings are missing for `protocol`.
    pub fn from_lookup<F>(
        layout: &Layout,
        protocol: ApiProtocol,
        fallback: bool,
        lookup: F,
    ) -> Result<Self>
    where
        F: Fn(&[&str]) -> Option<String>,
    {
        let eng_name = protocol.as_engine_name();
        let (base_url, api_key, model) = match (protocol, fallback) {
            (ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses, false) => {
                let base = lookup(&["COOK_API_URL", "OPENAI_BASE_URL"])
                    .unwrap_or_else(|| DEFAULT_OPENAI_BASE.to_string());
                let key = lookup(&["COOK_API_KEY", "OPENAI_API_KEY"]).ok_or_else(|| {
                    Error::msg(format!(
                        "COOK_ENGINE={eng_name} requires COOK_API_KEY or OPENAI_API_KEY"
                    ))
                })?;
                let model = lookup(&["COOK_MODEL", "OPENAI_MODEL"]).ok_or_else(|| {
                    Error::msg(format!(
                        "COOK_ENGINE={eng_name} requires COOK_MODEL or OPENAI_MODEL"
                    ))
                })?;
                (base, key, model)
            }
            (ApiProtocol::Anthropic, false) => {
                let base = lookup(&["COOK_API_URL", "ANTHROPIC_BASE_URL"])
                    .unwrap_or_else(|| DEFAULT_ANTHROPIC_BASE.to_string());
                let key = lookup(&["COOK_API_KEY", "ANTHROPIC_API_KEY"]).ok_or_else(|| {
                    Error::msg("COOK_ENGINE=anthropic requires COOK_API_KEY or ANTHROPIC_API_KEY")
                })?;
                let model = lookup(&["COOK_MODEL", "ANTHROPIC_MODEL"])
                    .unwrap_or_else(|| DEFAULT_ANTHROPIC_MODEL.to_string());
                (base, key, model)
            }
            (ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses, true) => {
                let base = lookup(&["COOK_FALLBACK_API_URL", "OPENAI_BASE_URL"])
                    .unwrap_or_else(|| DEFAULT_OPENAI_BASE.to_string());
                let key = lookup(&["COOK_FALLBACK_API_KEY", "OPENAI_API_KEY"]).ok_or_else(
                    || {
                        Error::msg(format!(
                            "COOK_FALLBACK_ENGINE={eng_name} requires COOK_FALLBACK_API_KEY or OPENAI_API_KEY"
                        ))
                    },
                )?;
                let model = lookup(&["COOK_FALLBACK_MODEL", "OPENAI_MODEL"]).ok_or_else(|| {
                    Error::msg(format!(
                        "COOK_FALLBACK_ENGINE={eng_name} requires COOK_FALLBACK_MODEL or OPENAI_MODEL"
                    ))
                })?;
                (base, key, model)
            }
            (ApiProtocol::Anthropic, true) => {
                let base = lookup(&["COOK_FALLBACK_API_URL", "ANTHROPIC_BASE_URL"])
                    .unwrap_or_else(|| DEFAULT_ANTHROPIC_BASE.to_string());
                let key = lookup(&["COOK_FALLBACK_API_KEY", "ANTHROPIC_API_KEY"]).ok_or_else(
                    || {
                        Error::msg(
                            "COOK_FALLBACK_ENGINE=anthropic requires COOK_FALLBACK_API_KEY or ANTHROPIC_API_KEY",
                        )
                    },
                )?;
                let model = lookup(&["COOK_FALLBACK_MODEL", "ANTHROPIC_MODEL"])
                    .unwrap_or_else(|| DEFAULT_ANTHROPIC_MODEL.to_string());
                (base, key, model)
            }
        };

        let effort = if fallback {
            lookup(&["COOK_FALLBACK_EFFORT"])
        } else {
            lookup(&["COOK_EFFORT", "COOK_REASONING_EFFORT"])
        };
        let service_tier = if fallback {
            lookup(&["COOK_FALLBACK_SERVICE_TIER"])
        } else {
            lookup(&["COOK_SERVICE_TIER"])
        }
        .and_then(|v| normalize_service_tier(&v));
        let default_max_tokens = match protocol {
            ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => None,
            ApiProtocol::Anthropic => Some(DEFAULT_ANTHROPIC_MAX_TOKENS),
        };
        let max_tokens = match lookup(&["COOK_MAX_TOKENS"]).as_deref() {
            Some(v)
                if v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("none") || v == "0" =>
            {
                default_max_tokens
            }
            Some(v) => v
                .parse::<u32>()
                .ok()
                .filter(|&n| n > 0)
                .or(default_max_tokens),
            None => default_max_tokens,
        };
        let max_tool_steps = lookup(&["COOK_MAX_TOOL_STEPS"])
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_MAX_TOOL_STEPS);
        let max_history_chars = lookup(&["COOK_MAX_HISTORY_CHARS"])
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&v| v >= MIN_MAX_HISTORY_CHARS)
            .unwrap_or_else(|| default_max_history_chars_for_model(&model));
        let http_timeout_ms = lookup(&["COOK_HTTP_TIMEOUT_MS"])
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_HTTP_TIMEOUT_MS);
        let turn_timeout_secs = lookup(&["COOK_TURN_TIMEOUT_SECS"])
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .or_else(|| {
                lookup(&["COOK_TIMEOUT_MS"])
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|&ms| ms >= 1_000)
                    .map(|ms| ms / 1_000)
            })
            .unwrap_or(DEFAULT_TURN_TIMEOUT_SECS);

        let http_timeout = Duration::from_millis(http_timeout_ms);
        let turn_timeout = Duration::from_secs(turn_timeout_secs);
        let http_idle_timeout = match lookup(&["COOK_HTTP_IDLE_TIMEOUT_MS"])
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
        {
            Some(ms) => Duration::from_millis(ms).min(http_timeout),
            None => {
                // Auto-bound per-read idle timeout to at most half the turn budget (floor 30s, cap 90s)
                // so a single silently stalled TCP/SSE connection cannot starve retry recovery.
                let half_turn =
                    (turn_timeout / 2).max(Duration::from_secs(MIN_AUTO_IDLE_TIMEOUT_SECS));
                Duration::from_millis(DEFAULT_HTTP_IDLE_TIMEOUT_MS)
                    .min(half_turn)
                    .min(http_timeout)
            }
        };

        let pre_action_timeout = lookup(&["COOK_PRE_ACTION_TIMEOUT_MS"])
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_millis);
        let wrap_up_grace_secs = lookup(&["COOK_WRAP_UP_GRACE_SECS"])
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_WRAP_UP_GRACE_SECS);
        let wrap_up_grace = Duration::from_secs(wrap_up_grace_secs);

        Ok(Self {
            protocol,
            base_url,
            api_key,
            model,
            effort,
            service_tier,
            max_tokens,
            max_tool_steps,
            max_history_chars,
            http_timeout,
            http_idle_timeout,
            pre_action_timeout,
            turn_timeout,
            wrap_up_grace,
            layout: layout.clone(),
        })
    }

    pub(super) fn endpoint_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.protocol {
            ApiProtocol::OpenAi => {
                if base.ends_with("/chat/completions") {
                    base.to_string()
                } else {
                    format!("{base}/chat/completions")
                }
            }
            ApiProtocol::OpenAiResponses => {
                if base.ends_with("/responses") {
                    base.to_string()
                } else {
                    format!("{base}/responses")
                }
            }
            ApiProtocol::Anthropic => {
                if base.ends_with("/messages") {
                    base.to_string()
                } else if base.ends_with("/v1") {
                    format!("{base}/messages")
                } else {
                    format!("{base}/v1/messages")
                }
            }
        }
    }
}

/// Per-`(endpoint, model)` auto-negotiated API capability flags so a downgrade on one model
/// (e.g. a text-only heartbeat override) never disables vision/effort on another model.
#[derive(Debug, Clone, Copy)]
pub(super) struct ModelCaps {
    pub(super) stream_options: bool,
    pub(super) active_reasoning: bool,
    pub(super) include_encrypted_reasoning: bool,
    pub(super) vision: bool,
    pub(super) max_completion_tokens: bool,
    pub(super) effort: bool,
    pub(super) adaptive_thinking: bool,
    pub(super) anthropic_max_tokens_fallback: bool,
    pub(super) omit_max_tokens: bool,
    pub(super) tool_choice_none: bool,
}

impl Default for ModelCaps {
    fn default() -> Self {
        Self {
            stream_options: true,
            active_reasoning: true,
            include_encrypted_reasoning: true,
            vision: true,
            max_completion_tokens: false,
            effort: true,
            adaptive_thinking: true,
            anthropic_max_tokens_fallback: false,
            omit_max_tokens: false,
            tool_choice_none: true,
        }
    }
}

/// Per-`(endpoint, model)` capability cache carrying a TTL timestamp for each learned downgrade.
pub(super) type ModelCapsCache =
    Mutex<std::collections::HashMap<(String, String), (ModelCaps, Instant)>>;

/// In-process Rust direct-API engine implementing [`Engine`].
pub struct ApiEngine {
    cfg: ApiConfig,
    http: ureq::Agent,
    store: SessionStore,
    caps_by_model: ModelCapsCache,
}

impl fmt::Debug for ApiEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiEngine").field("cfg", &self.cfg).finish()
    }
}

impl ApiEngine {
    /// Construct a new direct-API engine with a persistent keep-alive HTTP/TLS agent.
    #[must_use]
    pub fn new(cfg: ApiConfig) -> Self {
        let connect_timeout = Duration::from_secs(10)
            .min(cfg.http_timeout)
            .max(Duration::from_millis(1));
        let write_timeout = Duration::from_secs(30)
            .min(cfg.http_timeout)
            .max(Duration::from_millis(1));
        let read_timeout = cfg
            .http_idle_timeout
            .min(cfg.http_timeout)
            .max(Duration::from_millis(1));
        let http = ureq::AgentBuilder::new()
            .max_idle_connections_per_host(16)
            .timeout_connect(connect_timeout)
            .timeout_read(read_timeout)
            .timeout_write(write_timeout)
            .build();

        // Pre-warm TCP + TLS connection pool in the background on HTTPS endpoints (never fails boot).
        let warm_url = cfg.endpoint_url();
        if warm_url.starts_with("https://") {
            let warm_agent = http.clone();
            let _ = thread::Builder::new()
                .name("api-tls-warmup".into())
                .spawn(move || {
                    if let Ok(resp) = warm_agent.head(&warm_url).call() {
                        let _ = resp.into_string();
                    }
                });
        }

        let store = SessionStore::new(cfg.layout.sessions_dir());
        Self {
            cfg,
            http,
            store,
            caps_by_model: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Construct a direct-API engine from environment variables for `protocol`.
    ///
    /// # Errors
    ///
    /// Returns an error if required environment variables are missing.
    pub fn from_env(layout: &Layout, protocol: ApiProtocol) -> Result<Self> {
        Ok(Self::new(ApiConfig::from_env(layout, protocol)?))
    }

    /// Construct a 1-hop fallback direct-API engine from `COOK_FALLBACK_*` environment variables.
    ///
    /// # Errors
    ///
    /// Returns an error if required fallback environment variables are missing.
    pub fn from_fallback_env(layout: &Layout, protocol: ApiProtocol) -> Result<Self> {
        Ok(Self::new(ApiConfig::from_fallback_env(layout, protocol)?))
    }

    /// Construct a direct-API engine for per-thread overrides.
    ///
    /// # Errors
    ///
    /// Returns an error if the required provider key or model cannot be resolved.
    pub fn from_thread_overrides(
        layout: &Layout,
        protocol: ApiProtocol,
        api_url: Option<&str>,
        api_key_env: Option<&str>,
        model: Option<&str>,
    ) -> Result<Self> {
        Ok(Self::new(ApiConfig::from_thread_overrides(
            layout,
            protocol,
            api_url,
            api_key_env,
            model,
        )?))
    }
}

fn turn_env_override<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.trim())
}

impl Engine for ApiEngine {
    fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult> {
        self.store.prune_stale_spools();
        let ephemeral = turn_env_override(req.env, "COOK_EPHEMERAL_SESSION")
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let model_override = turn_env_override(req.env, "COOK_MODEL").filter(|v| !v.is_empty());
        let effort_override = turn_env_override(req.env, "COOK_EFFORT");
        let tier_override = turn_env_override(req.env, "COOK_SERVICE_TIER");
        let max_steps_override = turn_env_override(req.env, "COOK_MAX_TOOL_STEPS")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&v| v > 0);
        let turn_timeout_override = turn_env_override(req.env, "COOK_TURN_TIMEOUT_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0);
        let wrap_up_grace_override = turn_env_override(req.env, "COOK_WRAP_UP_GRACE_SECS")
            .and_then(|v| v.parse::<u64>().ok());
        let max_tokens_override = turn_env_override(req.env, "COOK_MAX_TOKENS")
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&v| v > 0);
        let max_history_override = turn_env_override(req.env, "COOK_MAX_HISTORY_CHARS")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&v| v >= MIN_MAX_HISTORY_CHARS);
        let has_override = model_override.is_some()
            || effort_override.is_some()
            || tier_override.is_some()
            || max_steps_override.is_some()
            || turn_timeout_override.is_some()
            || wrap_up_grace_override.is_some()
            || max_tokens_override.is_some()
            || max_history_override.is_some();
        let effective_cfg = if has_override {
            let mut cfg = self.cfg.clone();
            if let Some(m) = model_override {
                cfg.model = m.to_string();
            }
            if let Some(ef) = effort_override {
                cfg.effort = if ef.is_empty()
                    || ef.eq_ignore_ascii_case("off")
                    || (cfg.protocol == ApiProtocol::Anthropic && ef.eq_ignore_ascii_case("none"))
                {
                    None
                } else {
                    Some(ef.to_string())
                };
            }
            if let Some(tier) = tier_override {
                cfg.service_tier = normalize_service_tier(tier);
            }
            if let Some(steps) = max_steps_override {
                cfg.max_tool_steps = steps;
            }
            if let Some(secs) = turn_timeout_override {
                cfg.turn_timeout = Duration::from_secs(secs);
            }
            if let Some(secs) = wrap_up_grace_override {
                cfg.wrap_up_grace = Duration::from_secs(secs);
            }
            if let Some(toks) = max_tokens_override {
                cfg.max_tokens = Some(toks);
            }
            if let Some(hist) = max_history_override {
                cfg.max_history_chars = hist;
            } else if let Some(m) = model_override {
                if cfg.max_history_chars == default_max_history_chars_for_model(&self.cfg.model) {
                    cfg.max_history_chars = default_max_history_chars_for_model(m);
                }
            }
            Some(cfg)
        } else {
            None
        };
        let turn_cfg = effective_cfg.as_ref().unwrap_or(&self.cfg);
        let event_id_mark = turn_env_override(req.env, "COOK_EVENT_ID")
            .filter(|v| !v.is_empty())
            .map(str::to_string);

        let session_id = req
            .session_id
            .map(str::to_string)
            .unwrap_or_else(|| next_id("api"));
        let (mut session, repaired) = self.store.load(&session_id, turn_cfg.protocol);

        if let Some(sys) = req.system {
            if !sys.trim().is_empty() {
                session.system = Some(sys.to_string());
            }
        }
        if repaired > 0 {
            push_user_message(
                turn_cfg.protocol,
                &mut session.messages,
                &format!(
                    "[harness] repaired {repaired} unpaired tool call(s) from an interrupted previous turn"
                ),
            );
        }

        let (active_turn_start, active_root_block_idx) =
            match push_user_message(turn_cfg.protocol, &mut session.messages, req.prompt) {
                SteerUndo::PushedMessage => (session.messages.len().saturating_sub(1), 0),
                SteerUndo::AppendedBlock => {
                    let msg_idx = session.messages.len().saturating_sub(1);
                    let block_idx = session
                        .messages
                        .get(msg_idx)
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_array)
                        .map_or(0, |arr| arr.len().saturating_sub(1));
                    (msg_idx, block_idx)
                }
            };

        let started = Instant::now();
        let rt = TurnRuntime {
            cfg: turn_cfg,
            http: &self.http,
            store: &self.store,
            caps_by_model: &self.caps_by_model,
        };
        let run_res = run_unified_turn(
            &rt,
            &session_id,
            &mut session,
            active_turn_start,
            active_root_block_idx,
            req,
        );
        if ephemeral {
            self.store.delete(&session_id);
        }
        let out = run_res?;

        if !ephemeral {
            session
                .usage
                .finish_turn(&out.stats, started.elapsed().as_millis() as u64);
            if let Some(ref eid) = event_id_mark {
                session.record_turn_mark(eid);
            }
            self.store.save_checkpoint(&session_id, &session);
        }

        Ok(TurnResult {
            response: out.response,
            session_id: (!ephemeral).then_some(session_id),
            served_model: out.served_model.or_else(|| Some(turn_cfg.model.clone())),
            usage: out.stats.to_turn_usage_value(),
            outcome: out.outcome,
            applied_steers: Some(out.applied_steers),
        })
    }

    fn supports_steer(&self) -> bool {
        true
    }

    fn supports_session_surgery(&self) -> bool {
        true
    }

    fn session_needs_system(&self, session_id: &str) -> bool {
        !self.store.has_system_prompt(session_id)
    }

    fn info(&self) -> Value {
        json!({
            "kind": "api",
            "engine": self.cfg.protocol.as_engine_name(),
            "model": self.cfg.model,
            "effort": self.cfg.effort,
            "service_tier": self.cfg.service_tier,
            "api_url": sanitize_endpoint_url(&self.cfg.endpoint_url()),
            "max_tokens": self.cfg.max_tokens,
            "max_tool_steps": self.cfg.max_tool_steps,
            "turn_timeout_secs": self.cfg.turn_timeout.as_secs(),
            "max_history_chars": self.cfg.max_history_chars,
            "tools": ["bash", "view_image"],
        })
    }
}

fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use session::{repair_unpaired_tool_calls, trim_history_low_water, SessionUsage};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use tools::{execute_one_tool, try_parse_pure_ctl_command, ToolContext};
    use wire::{
        build_request_body, with_anthropic_cache_breakpoint, RequestOptions, StepUsage,
        TokenAccounting, ToolCall, ToolMode,
    };

    #[test]
    fn pure_ctl_command_parser_accepts_clean_invocations_and_rejects_shell_ops() {
        assert_eq!(
            try_parse_pure_ctl_command("cook ctl status"),
            Some(vec!["status".into()])
        );
        assert_eq!(
            try_parse_pure_ctl_command(r#"cook ctl wake 5 "hello world" --addr sim:dm:D1"#),
            Some(vec![
                "wake".into(),
                "5".into(),
                "hello world".into(),
                "--addr".into(),
                "sim:dm:D1".into(),
            ])
        );
        assert_eq!(
            try_parse_pure_ctl_command("cook ctl capabilities mcp-call srv tool '{\"qty\":7}'"),
            Some(vec![
                "capabilities".into(),
                "mcp-call".into(),
                "srv".into(),
                "tool".into(),
                r#"{"qty":7}"#.into(),
            ])
        );
        for unsafe_cmd in [
            "cook ctl status | jq .pid",
            "cook ctl status && echo ok",
            "cook ctl wake 5 $FOO",
            "cook ctl status; ls",
            "uname -s",
            "agent status",
        ] {
            assert!(
                try_parse_pure_ctl_command(unsafe_cmd).is_none(),
                "must fall back to sh for {unsafe_cmd:?}"
            );
        }
    }

    #[test]
    fn endpoint_url_handles_bare_versioned_and_full_paths() {
        let mk = |protocol, base_url: &str| {
            ApiConfig::new(
                protocol,
                base_url,
                "k",
                "m",
                Layout::new(PathBuf::from("/tmp/agent-test-endpoint")),
            )
        };
        assert_eq!(
            mk(ApiProtocol::Anthropic, "https://api.anthropic.com").endpoint_url(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            mk(
                ApiProtocol::Anthropic,
                "https://proxy.example/apps/anthropic/"
            )
            .endpoint_url(),
            "https://proxy.example/apps/anthropic/v1/messages"
        );
        assert_eq!(
            mk(ApiProtocol::Anthropic, "https://api.anthropic.com/v1").endpoint_url(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            mk(
                ApiProtocol::Anthropic,
                "https://api.anthropic.com/v1/messages"
            )
            .endpoint_url(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            mk(ApiProtocol::OpenAi, "https://api.cerebras.ai/v1").endpoint_url(),
            "https://api.cerebras.ai/v1/chat/completions"
        );
        assert_eq!(
            mk(
                ApiProtocol::OpenAi,
                "https://api.openai.com/v1/chat/completions"
            )
            .endpoint_url(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            mk(ApiProtocol::OpenAiResponses, "https://api.openai.com/v1").endpoint_url(),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            mk(
                ApiProtocol::OpenAiResponses,
                "https://api.openai.com/v1/responses"
            )
            .endpoint_url(),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            ApiProtocol::from_engine_name("openai-responses"),
            Some(ApiProtocol::OpenAiResponses)
        );
        assert_eq!(
            ApiProtocol::from_engine_name("responses"),
            Some(ApiProtocol::OpenAiResponses)
        );
        assert_eq!(
            ApiProtocol::OpenAiResponses.as_engine_name(),
            "openai-responses"
        );
    }

    #[test]
    fn cache_hit_pct_handles_inclusive_openai_and_exclusive_anthropic_accurately() {
        let mut oa = SessionUsage::default();
        oa.record_step(StepUsage {
            accounting: TokenAccounting::Inclusive,
            observed: true,
            saw_input: true,
            saw_output: true,
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 80,
            cache_write_tokens: 0,
            reasoning_tokens: 5,
        });
        assert_eq!(oa.cache_hit_pct, Some(80.0));
        assert_eq!(oa.last_context_tokens, 100);

        let mut ant = SessionUsage::default();
        ant.record_step(StepUsage {
            accounting: TokenAccounting::Exclusive,
            observed: true,
            saw_input: true,
            saw_output: true,
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 800,
            cache_write_tokens: 100,
            reasoning_tokens: 0,
        });
        assert_eq!(ant.cache_hit_pct, Some(80.0));
        assert_eq!(ant.last_context_tokens, 1000);

        // 0% cache hit is distinguished from None (no observed tokens).
        let mut zero = SessionUsage::default();
        zero.record_step(StepUsage {
            accounting: TokenAccounting::Inclusive,
            observed: true,
            saw_input: true,
            saw_output: true,
            input_tokens: 500,
            output_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
        });
        assert_eq!(zero.cache_hit_pct, Some(0.0));
    }

    #[test]
    fn turn_scoped_reasoning_preserves_active_turn_and_strips_prior_turns() {
        let cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            "https://api.fireworks.ai/inference/v1",
            "k",
            "kimi-k3",
            Layout::new(PathBuf::from("/tmp/agent-test-rc")),
        );
        let msgs = vec![
            json!({ "role": "user", "content": "turn 1" }),
            json!({ "role": "assistant", "content": "done 1", "reasoning_content": "old thought" }),
            json!({ "role": "user", "content": "turn 2" }),
            json!({
                "role": "assistant",
                "content": null,
                "reasoning_content": "active thought",
                "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }]
            }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "ok" }),
        ];
        let body_off = build_request_body(
            &cfg,
            Some("Sys"),
            &msgs,
            RequestOptions {
                tool_mode: ToolMode::Auto,
                include_stream_usage: true,
                active_turn_start: 2,
                send_active_reasoning: false,
                send_encrypted_reasoning: true,
                prompt_cache_key: None,
                send_images: true,
                use_max_completion_tokens: false,
                send_effort: true,
                send_adaptive_thinking: true,
                max_tokens_override: None,
                omit_max_tokens: false,
            },
        );
        let wire_off = body_off["messages"].as_array().expect("messages");
        assert!(wire_off[2].get("reasoning_content").is_none());
        assert!(wire_off[4].get("reasoning_content").is_none());
        assert_eq!(wire_off[4]["content"], "");

        let body_turn = build_request_body(
            &cfg,
            Some("Sys"),
            &msgs,
            RequestOptions {
                tool_mode: ToolMode::Auto,
                include_stream_usage: true,
                active_turn_start: 2,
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
        );
        let wire_turn = body_turn["messages"].as_array().expect("messages");
        // wire_turn[0] is system; wire_turn[2] is old assistant (idx 1 < 2 -> stripped!)
        assert!(wire_turn[2].get("reasoning_content").is_none());
        // wire_turn[4] is active assistant (idx 3 >= 2 -> preserved, and content null -> ""!)
        assert_eq!(wire_turn[4]["reasoning_content"], "active thought");
        assert_eq!(wire_turn[4]["content"], "");
        assert_eq!(body_turn["stream_options"]["include_usage"], true);
    }

    #[test]
    fn repair_unpaired_tool_calls_heals_openai_and_anthropic_crashes() {
        let mut oa = vec![
            json!({ "role": "user", "content": "run" }),
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c1" }, { "id": "c2" }] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "ok" }),
        ];
        assert_eq!(repair_unpaired_tool_calls(&mut oa, ApiProtocol::OpenAi), 1);
        assert_eq!(oa.len(), 4);
        assert_eq!(oa[2]["tool_call_id"], "c2");

        let mut ant = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "run" }] }),
            json!({ "role": "assistant", "content": [
                { "type": "tool_use", "id": "tu1", "name": "bash", "input": {} },
                { "type": "tool_use", "id": "tu2", "name": "bash", "input": {} }
            ] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "tu2", "content": "ok" }] }),
        ];
        assert_eq!(
            repair_unpaired_tool_calls(&mut ant, ApiProtocol::Anthropic),
            1
        );
        // Must merge into the existing user message instead of inserting consecutive user messages!
        assert_eq!(ant.len(), 3);
        assert_eq!(ant[2]["content"][0]["tool_use_id"], "tu1");
        assert_eq!(ant[2]["content"][1]["tool_use_id"], "tu2");
    }

    #[test]
    fn anthropic_cache_breakpoint_and_low_water_trim_preserve_valid_boundaries() {
        let mut msgs = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "turn 1" }] }),
            json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "bash", "input": { "command": "echo 1" } }] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "1" }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "done 1" }] }),
            json!({ "role": "user", "content": [{ "type": "text", "text": "turn 2" }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "done 2" }] }),
        ];
        let cached = with_anthropic_cache_breakpoint(&msgs);
        assert_eq!(
            cached[4]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert!(msgs[4]["content"][0].get("cache_control").is_none());

        let trim_ant =
            trim_history_low_water(&mut msgs, 200, ApiProtocol::Anthropic, 4, true, None);
        assert_eq!(trim_ant.dropped_messages, 4);
        assert!(!trim_ant.pinned_root);
        assert_eq!(trim_ant.new_active_turn_start, 0);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["content"][0]["text"], "turn 2");

        // Multi-turn history with a bloated prior-turn tool output MUST compact the bloated
        // tool output FIRST so Turn 1's user instructions & assistant reply stay intact, with the
        // archive path embedded inline rather than mutating `messages[0]`.
        let mut oa = vec![
            json!({ "role": "user", "content": "u1_standing_rule" }),
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c1" }] }),
            json!({ "role": "tool", "tool_call_id": "c1", "content": "x".repeat(5_000) }),
            json!({ "role": "assistant", "content": "a1" }),
            json!({ "role": "user", "content": "u2" }),
            json!({ "role": "assistant", "content": "a2" }),
        ];
        let hint = PathBuf::from("/tmp/s1.archive.jsonl");
        let trim_oa_compact = trim_history_low_water(
            &mut oa,
            1_200,
            ApiProtocol::OpenAi,
            4,
            true,
            Some(hint.as_path()),
        );
        assert_eq!(trim_oa_compact.compacted_outputs, 1);
        assert_eq!(trim_oa_compact.dropped_messages, 0);
        assert!(!trim_oa_compact.pinned_root);
        assert_eq!(oa.len(), 6);
        assert_eq!(oa[0]["content"], "u1_standing_rule");
        assert!(oa[2]["content"]
            .as_str()
            .unwrap()
            .contains("/tmp/s1.archive.jsonl"));

        // When still over budget even after tool compaction, Stage 2 drops oldest prior turns cleanly.
        let trim_oa_drop = trim_history_low_water(&mut oa, 200, ApiProtocol::OpenAi, 4, true, None);
        assert_eq!(trim_oa_drop.dropped_messages, 4);
        assert!(!trim_oa_drop.pinned_root);
        assert_eq!(trim_oa_drop.new_active_turn_start, 0);
        assert_eq!(oa.len(), 2);
        assert_eq!(oa[0]["content"], "u2");

        // Latest tiny turn is never dropped even if it alone exceeds the budget.
        let trim_latest = trim_history_low_water(&mut oa, 10, ApiProtocol::OpenAi, 0, true, None);
        assert!(!trim_latest.did_work());
        assert_eq!(oa.len(), 2);

        // Long single turn with big older tool outputs MUST compact older tool outputs first
        // while keeping command trajectory and the last 3 steps intact!
        let mut big_tools = vec![json!({ "role": "user", "content": "ROOT_TASK" })];
        for i in 0..5 {
            big_tools.push(json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{ "id": format!("ct{i}") }]
            }));
            big_tools.push(json!({
                "role": "tool",
                "tool_call_id": format!("ct{i}"),
                "content": format!("HEAD_{i}_{}_TAIL_{i}", "M".repeat(3_500)),
            }));
        }
        let trim_cmp =
            trim_history_low_water(&mut big_tools, 15_000, ApiProtocol::OpenAi, 0, true, None);
        assert!(trim_cmp.compacted_outputs >= 2);
        assert_eq!(trim_cmp.dropped_messages, 0);
        assert_eq!(big_tools.len(), 11);
        assert!(big_tools[2]["content"]
            .as_str()
            .unwrap()
            .contains("HEAD_0_"));
        assert!(big_tools[2]["content"]
            .as_str()
            .unwrap()
            .contains("_TAIL_0"));
        assert!(big_tools[2]["content"]
            .as_str()
            .unwrap()
            .contains("compacted"));

        // Long single turn with many small steps MUST keep messages[0] pinned
        // and trim oldest complete assistant+tool step groups down to 70% low-water mark!
        let mut long_single = vec![json!({ "role": "user", "content": "ROOT_TASK_PROMPT" })];
        for i in 0..6 {
            long_single.push(json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{ "id": format!("c{i}") }]
            }));
            long_single.push(json!({
                "role": "tool",
                "tool_call_id": format!("c{i}"),
                "content": "Z".repeat(800),
            }));
        }
        long_single.push(json!({
            "role": "user",
            "content": "[harness] 2 tool step(s) left before wrap-up"
        }));
        let trim_single =
            trim_history_low_water(&mut long_single, 2_500, ApiProtocol::OpenAi, 0, true, None);
        assert!(trim_single.pinned_root);
        assert!(trim_single.dropped_messages > 0);
        assert_eq!(long_single[0]["content"], "ROOT_TASK_PROMPT");
        assert_eq!(long_single[1]["role"], "assistant");
        assert!(long_single.len() >= 5);

        // Prior completed turn's OpenAI reasoning_content is never sent on the wire and must NOT
        // count toward history_wire_char_len or trigger premature trimming!
        let mut prior_rc = vec![
            json!({ "role": "user", "content": "turn 1" }),
            json!({
                "role": "assistant",
                "content": "done 1",
                "reasoning_content": "R".repeat(50_000),
            }),
            json!({ "role": "user", "content": "turn 2" }),
        ];
        assert!(
            session::history_wire_char_len(&prior_rc, ApiProtocol::OpenAi, 2, true) < 1_000,
            "prior turn reasoning_content must not bloat wire char estimate"
        );
        let trim_prior =
            trim_history_low_water(&mut prior_rc, 5_000, ApiProtocol::OpenAi, 2, true, None);
        assert!(
            !trim_prior.did_work(),
            "prior turn reasoning_content must not trigger trim"
        );

        // Active turn over budget with huge older reasoning_content + source-file tool output MUST
        // strip stale reasoning_content (Stage 0) BEFORE compacting read source files (Stage 1)!
        let mut active_rc = vec![json!({ "role": "user", "content": "TRANSPILER_TASK" })];
        for i in 0..5 {
            active_rc.push(json!({
                "role": "assistant",
                "content": "",
                "reasoning_content": if i == 0 { "T".repeat(15_000) } else { "short".into() },
                "tool_calls": [{ "id": format!("r{i}") }]
            }));
            active_rc.push(json!({
                "role": "tool",
                "tool_call_id": format!("r{i}"),
                "content": format!("SOURCE_FILE_{i}_{}", "S".repeat(2_500)),
            }));
        }
        let trim_rc =
            trim_history_low_water(&mut active_rc, 20_000, ApiProtocol::OpenAi, 0, true, None);
        assert_eq!(trim_rc.stripped_reasoning, 1);
        assert_eq!(
            trim_rc.compacted_outputs, 0,
            "Stage 0 must preserve source-file tool outputs when stripping old reasoning suffices"
        );
        assert_eq!(trim_rc.dropped_messages, 0);
        assert!(active_rc[1].get("reasoning_content").is_none());
        assert!(active_rc[2]["content"]
            .as_str()
            .unwrap()
            .contains(&"S".repeat(2_500)));
        assert_eq!(trim_rc.archived.len(), 1);

        // When send_active_reasoning is false (downgraded model caps), active reasoning must NOT
        // bloat wire char len or trigger avoidable trimming!
        let mut no_rc = vec![
            json!({ "role": "user", "content": "hello" }),
            json!({ "role": "assistant", "content": "ok", "reasoning_content": "T".repeat(30_000) }),
        ];
        assert!(session::history_wire_char_len(&no_rc, ApiProtocol::OpenAi, 0, false) < 500);
        assert!(
            !trim_history_low_water(&mut no_rc, 5_000, ApiProtocol::OpenAi, 0, false, None)
                .did_work()
        );
    }

    #[test]
    fn bash_tool_honest_timeout_clamping_brace_expansion_and_process_group_kill() {
        let dir = std::env::temp_dir().join(format!(
            "agent-v3-tools-test-{}-{}",
            std::process::id(),
            crate::store::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let layout = Layout::new(dir.clone());
        let req = TurnRequest {
            system: None,
            prompt: "",
            session_id: None,
            workdir: &dir,
            env: &[],
            on_delta: None,
            on_progress: None,
            poll_interrupt: None,
        };
        let cancel = AtomicBool::new(false);
        let ctx = ToolContext {
            turn_deadline: Instant::now() + Duration::from_secs(120),
            cancelled: &cancel,
            vision_supported: true,
        };
        let call = |name: &str, input: Value| ToolCall {
            id: "t".into(),
            name: name.into(),
            raw_arguments: input.to_string(),
            input,
            parse_error: None,
            extra_content: None,
        };

        // Non-positive timeout is refused honestly without executing.
        let refused = execute_one_tool(
            &call("bash", json!({"command": "echo nope", "timeout_secs": 0})),
            &req,
            &layout,
            &ctx,
        )
        .text;
        assert!(refused.contains("positive integer"), "got {refused}");
        assert!(!refused.contains("nope"), "command should not have run");

        // Large positive timeout clamps cleanly to remaining turn budget instead of refusing.
        let clamped_ok = execute_one_tool(
            &call(
                "bash",
                json!({"command": "echo {alpha,beta}", "timeout_secs": 9999}),
            ),
            &req,
            &layout,
            &ctx,
        )
        .text;
        assert!(clamped_ok.contains("exit_code: 0"), "got {clamped_ok}");
        assert!(
            clamped_ok.contains("alpha beta"),
            "expected bash brace expansion, got {clamped_ok}"
        );

        // Process-group kill: `sleep 5` with timeout_secs=1 must finish in <1.8s.
        let t0 = Instant::now();
        let b = execute_one_tool(
            &call("bash", json!({"command": "sleep 5", "timeout_secs": 1})),
            &req,
            &layout,
            &ctx,
        )
        .text;
        let dt = t0.elapsed();
        assert!(b.contains("exit_code: 124"), "got {b}");
        assert!(
            dt < Duration::from_millis(1800),
            "process-group timeout hung waiting for grandchild: {dt:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repair_unpaired_tool_calls_scopes_per_step_on_reused_ids() {
        let mut oai = vec![
            json!({ "role": "user", "content": "turn 1" }),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }]
            }),
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "ok1" }),
            json!({ "role": "assistant", "content": "done1" }),
            json!({ "role": "user", "content": "turn 2" }),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }]
            }),
        ];
        assert_eq!(repair_unpaired_tool_calls(&mut oai, ApiProtocol::OpenAi), 1);
        assert_eq!(oai.last().and_then(|m| m["role"].as_str()), Some("tool"));
        assert_eq!(
            oai.last().and_then(|m| m["tool_call_id"].as_str()),
            Some("call_1")
        );

        let mut anth = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "t1" }] }),
            json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "u1", "name": "bash", "input": {} }] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "u1", "content": "ok" }] }),
            json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "u1", "name": "bash", "input": {} }] }),
        ];
        assert_eq!(
            repair_unpaired_tool_calls(&mut anth, ApiProtocol::Anthropic),
            1
        );
        assert_eq!(anth.len(), 5);
        assert_eq!(anth[4]["role"].as_str(), Some("user"));
        assert_eq!(anth[4]["content"][0]["tool_use_id"].as_str(), Some("u1"));
    }

    #[test]
    fn session_save_checkpoint_writes_disk_before_cache() {
        let dir =
            std::env::temp_dir().join(format!("cook-test-ckpt-diskfirst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let blocked = dir.join("not-a-dir");
        fs::write(&blocked, "blocker").expect("blocker");
        let store = SessionStore::new(blocked);
        let sess = session::StoredSession {
            system: Some("sys".into()),
            messages: vec![json!({ "role": "user", "content": "hi" })],
            ..Default::default()
        };
        store.save_checkpoint("s1", &sess);
        // Disk write failed, so cache MUST NOT hold stale in-memory state.
        assert!(!store.has_system_prompt("s1"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_stage2_then_stage3_anthropic_trim_preserves_root_prompt() {
        let big = "x".repeat(4_000);
        let mut msgs = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "old turn 1" }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": &big }] }),
            json!({ "role": "user", "content": [{ "type": "text", "text": "ROOT_TASK_INSTRUCTION_MUST_SURVIVE" }] }),
            json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "bash", "input": {} }] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "r1" }] }),
        ];
        // Stage 2 trims old turn 1 and inserts trim notice onto Anthropic messages[0].
        let r1 = trim_history_low_water(&mut msgs, 2_000, ApiProtocol::Anthropic, 2, true, None);
        assert!(r1.dropped_messages > 0);
        assert_eq!(r1.new_active_turn_start, 0);
        session::insert_trim_notice(
            &mut msgs,
            ApiProtocol::Anthropic,
            "[harness] trimmed 2 oldest message(s)",
            r1.pinned_root,
        );
        assert!(
            session::is_clean_turn_start(&msgs[0], ApiProtocol::Anthropic),
            "messages[0] with appended trim notice must remain a clean turn start"
        );
        // Grow active turn and trigger Stage 3 trim: root instruction MUST STILL BE PINNED!
        for i in 2..=6 {
            msgs.push(json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": format!("t{i}"), "name": "bash", "input": {} }] }));
            msgs.push(json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": format!("t{i}"), "content": "y".repeat(1_500) }] }));
        }
        let r2 = trim_history_low_water(
            &mut msgs,
            3_500,
            ApiProtocol::Anthropic,
            r1.new_active_turn_start,
            true,
            None,
        );
        assert!(
            r2.pinned_root,
            "Stage 3 must still pin the original root prompt"
        );
        let root_json = msgs[0].to_string();
        assert!(
            root_json.contains("ROOT_TASK_INSTRUCTION_MUST_SURVIVE"),
            "root instruction lost after Stage 2 -> Stage 3 trim: {root_json}"
        );
    }

    #[test]
    fn literal_harness_second_turn_root_survives_stage2_and_stage3_on_both_protocols() {
        for proto in [
            ApiProtocol::OpenAi,
            ApiProtocol::OpenAiResponses,
            ApiProtocol::Anthropic,
        ] {
            let mk_user = |txt: &str| match proto {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                    json!({ "role": "user", "content": txt })
                }
                ApiProtocol::Anthropic => {
                    json!({ "role": "user", "content": [{ "type": "text", "text": txt }] })
                }
            };
            let mk_asst_text = |txt: &str| match proto {
                ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                    json!({ "role": "assistant", "content": txt })
                }
                ApiProtocol::Anthropic => {
                    json!({ "role": "assistant", "content": [{ "type": "text", "text": txt }] })
                }
            };
            let mut msgs = vec![
                mk_user("PRIOR_ROOT"),
                mk_asst_text("done prior"),
                mk_user("[harness] CURRENT_ROOT"),
            ];
            let mut active = 2usize;
            for i in 0..5 {
                match proto {
                    ApiProtocol::OpenAi => {
                        msgs.push(json!({
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{ "id": format!("c{i}"), "type": "function", "function": { "name": "bash", "arguments": "{}" } }]
                        }));
                        msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": format!("c{i}"),
                            "content": "A".repeat(1_600),
                        }));
                    }
                    ApiProtocol::OpenAiResponses => {
                        msgs.push(json!({
                            "role": "assistant",
                            "content": "",
                            "_responses_items": [{ "type": "function_call", "call_id": format!("c{i}"), "name": "bash", "arguments": "{}" }]
                        }));
                        msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": format!("c{i}"),
                            "content": "A".repeat(1_600),
                        }));
                    }
                    ApiProtocol::Anthropic => {
                        msgs.push(json!({
                            "role": "assistant",
                            "content": [{ "type": "tool_use", "id": format!("c{i}"), "name": "bash", "input": {} }]
                        }));
                        msgs.push(json!({
                            "role": "user",
                            "content": [{ "type": "tool_result", "tool_use_id": format!("c{i}"), "content": "A".repeat(1_600) }]
                        }));
                    }
                }
                let r = trim_history_low_water(&mut msgs, 4_500, proto, active, true, None);
                active = r.new_active_turn_start;
                if r.dropped_messages > 0 {
                    let (ins, added) = session::insert_trim_notice(
                        &mut msgs,
                        proto,
                        "[harness] trimmed older messages",
                        r.pinned_root,
                    );
                    if added > 0 && ins <= active {
                        active += added;
                    }
                }
                assert!(
                    msgs[active].to_string().contains("[harness] CURRENT_ROOT"),
                    "step {i} ({proto:?}): literal active root lost! active={active} msgs={msgs:?}"
                );
            }
            assert!(
                !msgs.iter().any(|m| m.to_string().contains("PRIOR_ROOT")),
                "({proto:?}): PRIOR_ROOT should have been evicted before CURRENT_ROOT"
            );
        }
    }

    #[test]
    fn openai_responses_wire_preserves_encrypted_reasoning_strips_ids_and_repairs_orphans() {
        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAiResponses,
            "https://api.openai.com/v1",
            "k",
            "gpt-6.3-astra",
            Layout::new(PathBuf::from("/tmp/agent-test-responses")),
        );
        cfg.effort = Some("high".to_string());
        let mut msgs = vec![
            json!({ "role": "user", "content": "turn 1" }),
            json!({
                "role": "assistant",
                "content": "done 1",
                "_responses_items": [
                    { "type": "reasoning", "id": "rs_old", "encrypted_content": "old_enc", "summary": [] },
                    { "type": "message", "id": "msg_old", "role": "assistant", "content": [{ "type": "output_text", "text": "done 1" }] }
                ]
            }),
            json!({ "role": "user", "content": "turn 2" }),
            json!({
                "role": "assistant",
                "content": "",
                "_responses_items": [
                    { "type": "reasoning", "id": "rs_empty", "summary": [] },
                    { "type": "reasoning", "id": "rs_cur", "encrypted_content": "cur_enc", "summary": [] },
                    { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "bash", "arguments": "{\"command\":\"echo hi\"}" }
                ]
            }),
        ];
        // Unpaired function_call in _responses_items must be repaired cleanly.
        assert_eq!(
            repair_unpaired_tool_calls(&mut msgs, ApiProtocol::OpenAiResponses),
            1
        );
        assert_eq!(msgs.len(), 5);
        assert_eq!(msgs[4]["tool_call_id"], "call_1");

        let body = build_request_body(
            &cfg,
            Some("Be terse."),
            &msgs,
            RequestOptions {
                tool_mode: ToolMode::Auto,
                include_stream_usage: false,
                active_turn_start: 2,
                send_active_reasoning: true,
                send_encrypted_reasoning: true,
                prompt_cache_key: Some("sess-42"),
                send_images: true,
                use_max_completion_tokens: false,
                send_effort: true,
                send_adaptive_thinking: false,
                max_tokens_override: None,
                omit_max_tokens: false,
            },
        );
        assert_eq!(body["instructions"], "Be terse.");
        assert_eq!(body["store"], false);
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["prompt_cache_key"], "sess-42");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "bash");

        let input = body["input"].as_array().expect("input array");
        // turn1 user + turn1 message (rs_old stripped) + turn2 user + rs_cur (rs_empty skipped) + function_call + function_call_output = 6
        assert_eq!(input.len(), 6, "input={input:?}");
        assert_eq!(input[1]["type"], "message");
        assert!(input[1].get("id").is_none(), "message id must be stripped");
        assert_eq!(input[3]["type"], "reasoning");
        assert_eq!(input[3]["encrypted_content"], "cur_enc");
        assert!(
            input[3].get("id").is_none(),
            "reasoning id must be stripped"
        );
        assert_eq!(input[4]["type"], "function_call");
        assert_eq!(input[4]["call_id"], "call_1");
        assert!(
            input[4].get("id").is_none(),
            "function_call id must be stripped"
        );
        assert_eq!(input[5]["type"], "function_call_output");
        assert_eq!(input[5]["call_id"], "call_1");
    }

    #[test]
    fn http_idle_timeout_recovers_from_stalled_first_attempt() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let _srv = thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.expect("accept");
                let attempt = hits_srv.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    // Keep connection 0 open far longer than http_idle_timeout on a separate
                    // thread so the listener immediately accepts the retry connection.
                    thread::spawn(move || {
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        thread::sleep(Duration::from_millis(2500));
                    });
                    continue;
                }
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let sse = concat!(
                    "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"recovered ok\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let tmp = std::env::temp_dir().join(format!(
            "cook-idle-retry-{}-{}",
            std::process::id(),
            next_id("idle")
        ));
        let layout = Layout::new(tmp.clone());
        layout.ensure_dirs().unwrap();
        let mut cfg = ApiConfig::new(
            ApiProtocol::OpenAi,
            format!("http://{addr}/v1"),
            "sk-test",
            "gpt-test",
            layout,
        );
        cfg.http_idle_timeout = Duration::from_millis(120);
        cfg.http_timeout = Duration::from_secs(10);
        cfg.turn_timeout = Duration::from_secs(5);
        let engine = ApiEngine::new(cfg);

        let t0 = Instant::now();
        let res = engine
            .run_turn(&TurnRequest {
                system: None,
                prompt: "ping",
                session_id: Some("idle-retry-sess"),
                workdir: &tmp,
                env: &[],
                on_delta: None,
                on_progress: None,
                poll_interrupt: None,
            })
            .expect("second attempt should recover cleanly");
        assert_eq!(res.response.trim(), "recovered ok");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(
            t0.elapsed() < Duration::from_millis(1200),
            "expected client idle timeout recovery before server close (2500ms), got {:?}",
            t0.elapsed()
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn normalize_service_tier_treats_disable_tokens_as_none() {
        for off in [
            "", "  ", "off", "OFF", "none", "default", "standard", "disabled",
        ] {
            assert_eq!(normalize_service_tier(off), None, "input {off:?}");
        }
        assert_eq!(normalize_service_tier("fast").as_deref(), Some("fast"));
        assert_eq!(normalize_service_tier(" flex ").as_deref(), Some("flex"));
    }

    #[test]
    fn default_max_history_chars_scales_by_model_context_class() {
        assert_eq!(
            default_max_history_chars_for_model("deepseek-flash"),
            HISTORY_CHARS_MILLION_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("deepseek/deepseek-flash"),
            HISTORY_CHARS_MILLION_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("claude-opus-5-6"),
            HISTORY_CHARS_MILLION_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("gemini-4-neon"),
            HISTORY_CHARS_MILLION_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("gpt-6.3-astra"),
            HISTORY_CHARS_LARGE_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("kimi-k3.1-pro"),
            HISTORY_CHARS_LARGE_CTX
        );
        assert_eq!(
            default_max_history_chars_for_model("local-small-7b"),
            DEFAULT_MAX_HISTORY_CHARS
        );
    }

    #[test]
    fn content_idle_timeout_scales_for_large_contexts_and_retries() {
        let idle = Duration::from_secs(120);
        let cap = Duration::from_secs(600);
        let rem = Duration::from_secs(3600);
        // Small prompt: attempt 0 keeps fast 1x idle recovery, retries widen linearly up to cap.
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 50_000, 0),
            Duration::from_secs(120)
        );
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 50_000, 1),
            Duration::from_secs(240)
        );
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 50_000, 4),
            Duration::from_secs(600)
        );
        // Large (>=200k chars) prompt: starts at 2x to absorb heavy prefill/thinking pauses.
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 250_000, 0),
            Duration::from_secs(240)
        );
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 250_000, 1),
            Duration::from_secs(360)
        );
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, rem, 250_000, 4),
            Duration::from_secs(600)
        );
        // Clamped by remaining turn budget when tighter than scaled window.
        assert_eq!(
            turn::compute_content_idle_timeout(idle, cap, Duration::from_secs(90), 250_000, 0),
            Duration::from_secs(90)
        );
    }
}
