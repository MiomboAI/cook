//! Universal executable-plugin turn runner (stdin prompt → stdout JSON or plain text).
//!
//! Under the plugin model, the Rust kernel knows zero CLI flags or model catalogs.
//! Every engine (`agy`, `claude`, `codex`, `pi`, `kimi`, `grok`, `muse`, or custom)
//! is an executable plugin at `plugins/engines/<name>/run` (or `COOK_COMMAND`).

use crate::api_engine::{ApiEngine, ApiProtocol};
use crate::error::{Error, Result};
use crate::store::{find_plugin, signal_pgid, Layout, PluginKind, ThreadConfig, TurnProgress};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_MS: u64 = 900_000;
const STDOUT_CAP_BYTES: usize = 16 * 1024 * 1024;
const STDERR_CAP_BYTES: usize = 65_536;
const MAX_STREAM_LINE_BYTES: u64 = 16 * 1024 * 1024;
const PIPE_FLUSH_GRACE: Duration = Duration::from_millis(500);
const TIMEOUT_STDERR_GRACE: Duration = Duration::from_millis(120);

/// Callback invoked with cumulative visible text while an engine streams a reply.
pub type StreamCallback<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Callback invoked with structured task/plan progress snapshots during a turn.
pub type ProgressCallback<'a> = &'a (dyn Fn(&TurnProgress) + Send + Sync);

/// Asynchronous mid-turn control signal polled between tool-loop steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnInterrupt {
    /// Abort the in-flight turn cleanly (`cook ctl cancel <addr>`).
    Cancel,
    /// Inject a newly arrived urgent message directly into the active turn.
    Steer(String),
}

/// What interrupt signals the caller is currently willing to consume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptMask {
    /// Only check for hard turn cancellation; leave queued follow-up messages untouched.
    CancelOnly,
    /// Check for cancellation first, then optionally pop an eligible owner live-steer message.
    CancelOrSteer,
}

/// Callback polled for live cancel or (when allowed by [`InterruptMask`]) owner steering.
pub type InterruptCallback<'a> = &'a (dyn Fn(InterruptMask) -> Option<TurnInterrupt> + Send + Sync);

/// Inputs for one synchronous engine turn.
pub struct TurnRequest<'a> {
    /// Optional first-turn system context (`identity.md` + system prompt + L0 `memory.md`).
    pub system: Option<&'a str>,
    /// User message or signal text.
    pub prompt: &'a str,
    /// Existing engine session ID to resume, if any.
    pub session_id: Option<&'a str>,
    /// Working directory for the turn subprocess.
    pub workdir: &'a Path,
    /// Extra environment variables (`COOK_ROOT`, `COOK_ADDR`, `COOK_BIN`, etc.).
    pub env: &'a [(String, String)],
    /// Optional progressive streaming callback for cumulative visible text deltas.
    pub on_delta: Option<StreamCallback<'a>>,
    /// Optional structured progress callback for live task/plan snapshots.
    pub on_progress: Option<ProgressCallback<'a>>,
    /// Optional mid-turn interrupt callback polled between tool-loop steps.
    pub poll_interrupt: Option<InterruptCallback<'a>>,
}

impl fmt::Debug for TurnRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnRequest")
            .field("system", &self.system.map(str::len))
            .field("prompt_len", &self.prompt.len())
            .field("session_id", &self.session_id)
            .field("workdir", &self.workdir)
            .field("streaming", &self.on_delta.is_some())
            .field("progress", &self.on_progress.is_some())
            .field("interruptible", &self.poll_interrupt.is_some())
            .finish()
    }
}

/// Terminal outcome classification of an engine turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TurnOutcome {
    /// Normal reply (or intentional silence on ambient/signal turns).
    #[default]
    Completed,
    /// Stopped cleanly by operator/shutdown cancellation.
    Cancelled,
    /// Stopped cleanly at a step or wall-clock budget with a saved checkpoint.
    BudgetStopped,
    /// Refused by upstream provider safety policy.
    Refusal,
    /// Exhausted max_tokens continuation budget and returned a truncated response.
    MaxTokensTruncated,
    /// Exhausted consecutive empty-reply retries without producing visible text or tool calls.
    EmptyResponse,
}

impl TurnOutcome {
    /// Stable lowercase wire label used in JSON outputs and outbox dispositions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::BudgetStopped => "budget_stopped",
            Self::Refusal => "refusal",
            Self::MaxTokensTruncated => "truncated",
            Self::EmptyResponse => "empty_response",
        }
    }
}

/// Output parsed from one engine plugin turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnResult {
    /// Assistant reply text.
    pub response: String,
    /// Updated or preserved session ID.
    pub session_id: Option<String>,
    /// Optional model name reported by the plugin.
    pub served_model: Option<String>,
    /// Optional per-turn token/cache/cost telemetry reported by the engine plugin.
    pub usage: Option<Value>,
    /// Typed terminal outcome classification.
    pub outcome: TurnOutcome,
    /// Number of mid-turn steers actually applied to a completed model step (`None` = all).
    pub applied_steers: Option<usize>,
}

/// Uniform backend interface turning `(session_id, prompt)` into `(session_id, reply)`.
pub trait Engine: Send + Sync {
    /// Execute one inference turn.
    ///
    /// # Errors
    ///
    /// Returns an error if spawning, timeout, or non-zero exit occurs.
    fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult>;

    /// Secret-safe runtime metadata for self-introspection (`run/ready` & `cook ctl status`).
    #[must_use]
    fn info(&self) -> Value {
        json!({ "kind": "unknown" })
    }

    /// Whether this engine can inject mid-turn `TurnInterrupt::Steer` messages live.
    #[must_use]
    fn supports_steer(&self) -> bool {
        false
    }

    /// Whether this engine stores native JSON session transcripts compatible with
    /// `cook ctl session compact|fork`.
    #[must_use]
    fn supports_session_surgery(&self) -> bool {
        false
    }

    /// Whether `session_id` is missing its system prompt on this engine.
    #[must_use]
    fn session_needs_system(&self, _session_id: &str) -> bool {
        false
    }
}

/// Runs any executable plugin (`plugins/engines/<name>/run` or `COOK_COMMAND`).
#[derive(Debug, Clone)]
pub struct PluginEngine {
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    extra_env: Vec<(String, String)>,
    info: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PluginScope {
    Primary,
    Fallback,
    ThreadOverride,
}

impl PluginEngine {
    /// Construct an engine invoking `program` with `args` and `timeout`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>, timeout: Duration) -> Self {
        let program = program.into();
        let info = json!({
            "kind": "plugin",
            "program": program.display().to_string(),
        });
        Self {
            program,
            args,
            timeout,
            extra_env: Vec::new(),
            info,
        }
    }

    /// Resolve `COOK_ENGINE` (or `COOK_ENGINE=command` + `COOK_COMMAND`) from environment.
    ///
    /// # Errors
    ///
    /// Returns an error if `COOK_ENGINE` is missing or the plugin executable cannot be found.
    pub fn from_env(layout: &Layout) -> Result<Self> {
        let engine_name = std::env::var("COOK_ENGINE")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                Error::invalid_input(
                    "COOK_ENGINE must be set (plugin name under plugins/engines/ or \"command\")",
                )
            })?;
        Self::from_name_with_scope(layout, &engine_name, PluginScope::Primary)
    }

    /// Resolve an optional 1-hop fallback plugin engine from `COOK_FALLBACK_ENGINE` and
    /// `COOK_FALLBACK_{MODEL,EFFORT,SERVICE_TIER,COMMAND}` overrides.
    ///
    /// # Errors
    ///
    /// Returns an error if the named fallback plugin or command cannot be resolved.
    pub fn from_fallback_env(layout: &Layout, engine_name: &str) -> Result<Self> {
        Self::from_name_with_scope(layout, engine_name, PluginScope::Fallback)
    }

    /// Resolve a named plugin engine for a per-thread override (isolated from primary
    /// `COOK_MODEL`/`COOK_EFFORT`/`COOK_SERVICE_TIER` so switching engines never leaks
    /// an incompatible primary model string into another harness).
    ///
    /// # Errors
    ///
    /// Returns an error if the named plugin cannot be found or lacks an executable `run`.
    pub fn from_thread_name(layout: &Layout, engine_name: &str) -> Result<Self> {
        Self::from_name_with_scope(layout, engine_name, PluginScope::ThreadOverride)
    }

    fn from_name_with_scope(
        layout: &Layout,
        engine_name: &str,
        scope: PluginScope,
    ) -> Result<Self> {
        let timeout_ms = std::env::var("COOK_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        let timeout = Duration::from_millis(timeout_ms);

        if engine_name == "command" {
            let cmd_var = if scope == PluginScope::Fallback {
                "COOK_FALLBACK_COMMAND"
            } else {
                "COOK_COMMAND"
            };
            let cmd = std::env::var(cmd_var)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| {
                    Error::invalid_input(format!("engine=command requires {cmd_var}"))
                })?;
            let mut eng = Self::new("sh", vec!["-c".into(), cmd], timeout);
            // Omit raw command string from secret-safe runtime metadata.
            eng.info = json!({
                "kind": "command",
                "engine": "command",
                "timeout_ms": timeout_ms,
            });
            return Ok(eng);
        }

        let plugin = find_plugin(layout, PluginKind::Engine, engine_name)?;
        let run = plugin.entrypoint("run").ok_or_else(|| {
            Error::msg(format!(
                "engine plugin {engine_name:?} lacks executable entrypoint {}",
                plugin.dir.join("run").display()
            ))
        })?;
        let prefix = engine_name.to_ascii_uppercase().replace('-', "_");
        let env_nonempty = |k: &str| layout.resolve_env(&[k]);
        let manifest_str = |key: &str| {
            plugin
                .manifest
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let pick = |shared: &str, manifest_key: &str| -> Option<String> {
            let scoped = match scope {
                PluginScope::Primary => env_nonempty(&format!("COOK_{shared}")),
                PluginScope::Fallback => env_nonempty(&format!("COOK_FALLBACK_{shared}")),
                PluginScope::ThreadOverride => None,
            };
            scoped
                .or_else(|| env_nonempty(&format!("{prefix}_{shared}")))
                .or_else(|| manifest_str(manifest_key))
        };
        let model = pick("MODEL", "default_model");
        let effort = pick("EFFORT", "default_effort");
        let service_tier = pick("SERVICE_TIER", "default_service_tier");
        let mut eng = Self::new(&run, Vec::new(), timeout);
        if scope != PluginScope::Primary {
            // Isolate fallback and per-thread plugins from primary COOK_MODEL/COOK_EFFORT/COOK_SERVICE_TIER
            // while still letting per-turn req.env overrides win when present.
            eng.extra_env
                .push(("COOK_MODEL".into(), model.clone().unwrap_or_default()));
            eng.extra_env
                .push(("COOK_EFFORT".into(), effort.clone().unwrap_or_default()));
            eng.extra_env.push((
                "COOK_SERVICE_TIER".into(),
                service_tier.clone().unwrap_or_default(),
            ));
        }
        let loads_agents_md = plugin
            .manifest
            .get("loads_agents_md")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        eng.info = json!({
            "kind": "plugin",
            "engine": engine_name,
            "model": model,
            "effort": effort,
            "service_tier": service_tier,
            "loads_agents_md": loads_agents_md,
            "binary": env_nonempty(&format!("{prefix}_BIN"))
                .or_else(|| manifest_str("binary"))
                .unwrap_or_else(|| engine_name.to_string()),
            "entrypoint": run.display().to_string(),
            "timeout_ms": timeout_ms,
        });
        Ok(eng)
    }
}

impl Engine for PluginEngine {
    fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult> {
        let mut env = self.extra_env.clone();
        env.extend_from_slice(req.env);
        if !env.iter().any(|(k, _)| k == "COOK_WORKDIR") {
            env.push(("COOK_WORKDIR".into(), req.workdir.display().to_string()));
        }
        if let Some(sid) = req.session_id {
            env.push(("COOK_SESSION_ID".into(), sid.to_string()));
        }
        if req.on_delta.is_some() || req.on_progress.is_some() {
            env.push(("COOK_STREAM".into(), "1".into()));
        }
        let stdin_owned = match req.system {
            Some(sys) if !sys.trim().is_empty() => {
                format!("{}\n\n{}", sys.trim(), req.prompt).into_bytes()
            }
            _ => req.prompt.as_bytes().to_vec(),
        };
        let timeout = req
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "COOK_TURN_TIMEOUT_SECS")
            .and_then(|(_, v)| v.trim().parse::<u64>().ok())
            .filter(|&s| s > 0)
            .map(Duration::from_secs)
            .unwrap_or(self.timeout);
        let stdout = run_subprocess(&self.program, &self.args, &env, stdin_owned, timeout, req)?;
        Ok(parse_plugin_output(&stdout, req.session_id))
    }

    fn info(&self) -> Value {
        self.info.clone()
    }
}

type MockFn = Box<dyn Fn(&TurnRequest<'_>) -> Result<TurnResult> + Send + Sync>;

/// Deterministic mock engine for `selftest` and offline integration suites.
pub struct MockEngine {
    handler: MockFn,
}

impl fmt::Debug for MockEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockEngine").finish_non_exhaustive()
    }
}

impl MockEngine {
    /// Construct a mock engine that always returns `reply`.
    #[must_use]
    pub fn fixed(reply: impl Into<String>) -> Self {
        let reply = reply.into();
        Self::from_fn(move |req| {
            Ok(TurnResult {
                response: reply.clone(),
                session_id: req
                    .session_id
                    .map(str::to_string)
                    .or_else(|| Some("mock-session-1".into())),
                served_model: Some("mock".into()),
                usage: None,
                ..TurnResult::default()
            })
        })
    }

    /// Construct a mock engine backed by a custom callback.
    #[must_use]
    pub fn from_fn<F>(handler: F) -> Self
    where
        F: Fn(&TurnRequest<'_>) -> Result<TurnResult> + Send + Sync + 'static,
    {
        Self {
            handler: Box::new(handler),
        }
    }
}

impl Engine for MockEngine {
    fn run_turn(&self, req: &TurnRequest<'_>) -> Result<TurnResult> {
        (self.handler)(req)
    }

    fn info(&self) -> Value {
        json!({ "kind": "mock", "engine": "mock", "model": "mock" })
    }
}

/// Engine selection mode for [`resolve_engine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineMode {
    /// Production mode: resolves `COOK_ENGINE` plugin or command.
    Production,
    /// Offline smoke mode: uses a deterministic [`MockEngine`].
    Mock,
}

/// Resolve the active [`Engine`] for `mode`.
///
/// # Errors
///
/// Returns an error if `COOK_ENGINE` is missing or invalid in [`EngineMode::Production`].
pub fn resolve_engine(layout: &Layout, mode: EngineMode) -> Result<Arc<dyn Engine>> {
    if mode == EngineMode::Mock {
        return Ok(Arc::new(MockEngine::from_fn(|req| {
            let preview: String = req
                .prompt
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .chars()
                .take(500)
                .collect();
            Ok(TurnResult {
                response: format!("mock ack: {preview}"),
                session_id: req
                    .session_id
                    .map(str::to_string)
                    .or_else(|| Some("mock-session-1".into())),
                served_model: Some("mock".into()),
                usage: None,
                ..TurnResult::default()
            })
        })));
    }
    if let Ok(raw) = std::env::var("COOK_ENGINE") {
        if let Some(proto) = ApiProtocol::from_engine_name(&raw) {
            return Ok(Arc::new(ApiEngine::from_env(layout, proto)?));
        }
    }
    Ok(Arc::new(PluginEngine::from_env(layout)?))
}

/// Resolve an optional 1-hop quota/auth fallback [`Engine`] configured via `COOK_FALLBACK_ENGINE`.
///
/// Misconfigured fallbacks log a warning and return `None` rather than blocking startup.
#[must_use]
pub fn resolve_fallback_engine(layout: &Layout, mode: EngineMode) -> Option<Arc<dyn Engine>> {
    if mode == EngineMode::Mock {
        return None;
    }
    let raw = std::env::var("COOK_FALLBACK_ENGINE")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())?;
    let res: Result<Arc<dyn Engine>> = match ApiProtocol::from_engine_name(&raw) {
        Some(proto) => {
            ApiEngine::from_fallback_env(layout, proto).map(|e| Arc::new(e) as Arc<dyn Engine>)
        }
        None => {
            PluginEngine::from_fallback_env(layout, &raw).map(|e| Arc::new(e) as Arc<dyn Engine>)
        }
    };
    match res {
        Ok(eng) => Some(eng),
        Err(err) => {
            eprintln!("kernel: ignoring invalid COOK_FALLBACK_ENGINE={raw:?}: {err}");
            None
        }
    }
}

/// Resolve a named engine for a per-thread override (either a native direct-API protocol or any
/// discovered engine plugin under `plugins/engines/<name>/run`).
///
/// # Errors
///
/// Returns an error if the named engine or its required API credentials cannot be resolved.
pub fn resolve_engine_for_thread(
    layout: &Layout,
    engine_name: &str,
    api_url: Option<&str>,
    api_key_env: Option<&str>,
    model_hint: Option<&str>,
) -> Result<Arc<dyn Engine>> {
    let clean = engine_name.trim().to_ascii_lowercase();
    if let Some(proto) = ApiProtocol::from_engine_name(&clean) {
        return Ok(Arc::new(ApiEngine::from_thread_overrides(
            layout,
            proto,
            api_url,
            api_key_env,
            model_hint,
        )?));
    }
    Ok(Arc::new(PluginEngine::from_thread_name(layout, &clean)?))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EngineCacheKey {
    engine: String,
    api_url: Option<String>,
    api_key_env: Option<String>,
}

/// Thread-safe lazy engine registry allowing one Cook kernel to run heterogeneous engines and
/// providers concurrently across different threads while preserving zero-lock fast path for the
/// default primary engine.
pub struct EngineRegistry {
    layout: Layout,
    default_engine: Arc<dyn Engine>,
    default_fallback: Option<Arc<dyn Engine>>,
    cache: Mutex<HashMap<EngineCacheKey, Arc<dyn Engine>>>,
}

impl fmt::Debug for EngineRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineRegistry")
            .field("default_engine", &self.default_engine.info())
            .finish_non_exhaustive()
    }
}

impl EngineRegistry {
    /// Build a registry backed by the kernel's default primary and optional fallback engines.
    #[must_use]
    pub fn new(
        layout: Layout,
        default_engine: Arc<dyn Engine>,
        default_fallback: Option<Arc<dyn Engine>>,
    ) -> Self {
        Self {
            layout,
            default_engine,
            default_fallback,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Default primary engine configured at boot.
    #[must_use]
    pub fn default_engine(&self) -> &Arc<dyn Engine> {
        &self.default_engine
    }

    /// Default 1-hop fallback engine configured at boot, if any.
    #[must_use]
    pub fn default_fallback(&self) -> Option<&Arc<dyn Engine>> {
        self.default_fallback.as_ref()
    }

    /// Resolve the active primary engine for `cfg`. When `cfg` does not override `engine`,
    /// `api_url`, or `api_key_env`, returns the default engine directly with zero lock overhead.
    ///
    /// # Errors
    ///
    /// Returns an error if the thread's overridden engine or provider credentials are invalid.
    pub fn resolve_primary(&self, cfg: Option<&ThreadConfig>) -> Result<Arc<dyn Engine>> {
        let Some(c) = cfg else {
            return Ok(Arc::clone(&self.default_engine));
        };
        let wants_custom = c.engine.is_some() || c.api_url.is_some() || c.api_key_env.is_some();
        if !wants_custom {
            return Ok(Arc::clone(&self.default_engine));
        }
        let default_info = self.default_engine.info();
        let default_name = default_info
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_name = c
            .engine
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name)
            .to_ascii_lowercase();

        // Fast path: explicit engine matches default and no custom URL/key override.
        if c.api_url.is_none()
            && c.api_key_env.is_none()
            && target_name == default_name.to_ascii_lowercase()
        {
            return Ok(Arc::clone(&self.default_engine));
        }

        // Custom endpoints (e.g. DeepSeek/Gemini/vLLM via --api-url) have no shared default model,
        // so require an explicit --model on the thread rather than borrowing a cached sibling model.
        if (c.api_url.is_some() || c.api_key_env.is_some())
            && ApiProtocol::from_engine_name(&target_name).is_some()
            && c.model.as_deref().map(str::trim).is_none_or(str::is_empty)
        {
            return Err(Error::invalid_input(format!(
                "thread custom endpoint on engine={target_name} requires explicit --model <id>"
            )));
        }

        let key = EngineCacheKey {
            engine: target_name.clone(),
            api_url: c.api_url.clone(),
            api_key_env: c.api_key_env.clone(),
        };
        if let Some(hit) = self
            .cache
            .lock()
            .expect("engine registry lock poisoned")
            .get(&key)
            .cloned()
        {
            return Ok(hit);
        }
        let built = resolve_engine_for_thread(
            &self.layout,
            &target_name,
            c.api_url.as_deref(),
            c.api_key_env.as_deref(),
            c.model.as_deref(),
        )?;
        let mut guard = self.cache.lock().expect("engine registry lock poisoned");
        if guard.len() >= 64 {
            guard.clear();
        }
        Ok(Arc::clone(guard.entry(key).or_insert(built)))
    }

    /// Resolve the optional 1-hop fallback engine for `cfg`.
    #[must_use]
    pub fn resolve_fallback(&self, cfg: Option<&ThreadConfig>) -> Option<Arc<dyn Engine>> {
        let Some(fb_name) = cfg
            .and_then(|c| c.fallback_engine.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return self.default_fallback.clone();
        };
        let key = EngineCacheKey {
            engine: fb_name.to_ascii_lowercase(),
            api_url: None,
            api_key_env: None,
        };
        if let Some(hit) = self
            .cache
            .lock()
            .expect("engine registry lock poisoned")
            .get(&key)
            .cloned()
        {
            return Some(hit);
        }
        let fb_model = cfg.and_then(|c| c.fallback_model.as_deref());
        match resolve_engine_for_thread(&self.layout, &key.engine, None, None, fb_model) {
            Ok(built) => {
                let mut guard = self.cache.lock().expect("engine registry lock poisoned");
                if guard.len() >= 64 {
                    guard.clear();
                }
                Some(Arc::clone(guard.entry(key).or_insert(built)))
            }
            Err(err) => {
                eprintln!("kernel: ignoring invalid thread fallback_engine={fb_name:?}: {err}");
                self.default_fallback.clone()
            }
        }
    }
}

/// Parse plugin stdout: JSON `{"response", "session_id"?, "served_model"?, "usage"?}` (whole stdout or
/// the last such line of JSONL output, even after warning preamble lines) or plain text.
#[must_use]
pub fn parse_plugin_output(stdout: &str, fallback_session_id: Option<&str>) -> TurnResult {
    let trimmed = stdout.trim();
    let as_turn = |val: &Value| -> Option<TurnResult> {
        let response = val.get("response").and_then(Value::as_str)?;
        let outcome = match val.get("outcome").and_then(Value::as_str) {
            Some("cancelled") => TurnOutcome::Cancelled,
            Some("budget_stopped") => TurnOutcome::BudgetStopped,
            Some("refusal") => TurnOutcome::Refusal,
            Some("truncated") => TurnOutcome::MaxTokensTruncated,
            Some("empty_response") => TurnOutcome::EmptyResponse,
            _ => TurnOutcome::Completed,
        };
        Some(TurnResult {
            response: response.to_string(),
            session_id: val
                .get("session_id")
                .and_then(Value::as_str)
                .or(fallback_session_id)
                .map(str::to_string),
            served_model: val
                .get("served_model")
                .and_then(Value::as_str)
                .map(str::to_string),
            usage: val.get("usage").filter(|u| u.is_object()).cloned(),
            outcome,
            applied_steers: None,
        })
    };
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Some(turn) = serde_json::from_str::<Value>(trimmed)
            .ok()
            .as_ref()
            .and_then(as_turn)
        {
            return turn;
        }
    }
    for line in trimmed
        .lines()
        .rev()
        .map(str::trim)
        .filter(|l| l.starts_with('{') && l.ends_with('}'))
    {
        if let Some(turn) = serde_json::from_str::<Value>(line)
            .ok()
            .as_ref()
            .and_then(as_turn)
        {
            return turn;
        }
    }
    TurnResult {
        response: stdout.to_string(),
        session_id: fallback_session_id.map(str::to_string),
        served_model: None,
        usage: None,
        ..TurnResult::default()
    }
}

fn terminate_process_group(child: &mut std::process::Child) {
    let pgid = child.id();
    let _ = signal_pgid(pgid, libc::SIGTERM);
    let grace = Instant::now() + Duration::from_millis(250);
    let mut direct_exited = false;
    while Instant::now() < grace {
        if child.try_wait().ok().flatten().is_some() {
            direct_exited = true;
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    // Always SIGKILL the process group so surviving grandchildren are reaped even if direct child exited.
    let _ = signal_pgid(pgid, libc::SIGKILL);
    if !direct_exited {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Spawn one engine plugin turn in `req.workdir`, honoring `req.poll_interrupt` (cancel) and relaying
/// streamed `{"partial": ...}` and `{"progress": ...}` stdout lines to `req.on_delta` / `req.on_progress`.
fn run_subprocess(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    stdin_bytes: Vec<u8>,
    timeout: Duration,
    req: &TurnRequest<'_>,
) -> Result<String> {
    let (workdir, poll_interrupt, on_partial, on_progress) = (
        req.workdir,
        req.poll_interrupt,
        req.on_delta,
        req.on_progress,
    );
    std::fs::create_dir_all(workdir)
        .map_err(|err| Error::io(format!("creating workdir {}", workdir.display()), err))?;

    let mut child = Command::new(program)
        .args(args)
        .current_dir(workdir)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| Error::msg(format!("spawning {}: {err}", program.display())))?;

    if let Some(mut stdin) = child.stdin.take() {
        thread::spawn(move || {
            let _ = stdin.write_all(&stdin_bytes);
        });
    }

    let out_buf = Arc::new(Mutex::new(VecDeque::new()));
    let err_buf = Arc::new(Mutex::new(VecDeque::new()));
    let (stream_tx, stream_rx) = mpsc::channel::<PluginStreamEvent>();
    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let out_handle = if on_partial.is_some() || on_progress.is_some() {
        drain_lines_with_partials(
            stdout_pipe,
            STDOUT_CAP_BYTES,
            Arc::clone(&out_buf),
            stream_tx,
        )
    } else {
        drop(stream_tx);
        drain_capped(stdout_pipe, STDOUT_CAP_BYTES, Arc::clone(&out_buf))
    };
    let err_handle = drain_capped(
        child.stderr.take().expect("stderr piped"),
        STDERR_CAP_BYTES,
        Arc::clone(&err_buf),
    );
    let forward_stream = || {
        let mut latest_partial: Option<String> = None;
        let mut latest_progress: Option<TurnProgress> = None;
        for ev in stream_rx.try_iter() {
            match ev {
                PluginStreamEvent::Partial(text) => latest_partial = Some(text),
                PluginStreamEvent::Progress(prog) => latest_progress = Some(prog),
            }
        }
        if let (Some(cb), Some(prog)) = (on_progress, latest_progress) {
            cb(&prog);
        }
        if let (Some(cb), Some(text)) = (on_partial, latest_partial) {
            cb(&text);
        }
    };

    let deadline = Instant::now() + timeout;
    let mut poll_ms = 1u64;
    let status = loop {
        forward_stream();
        match child
            .try_wait()
            .map_err(|err| Error::msg(format!("waiting on {}: {err}", program.display())))?
        {
            Some(status) => break status,
            None => {
                if let Some(poll) = poll_interrupt {
                    if matches!(poll(InterruptMask::CancelOnly), Some(TurnInterrupt::Cancel)) {
                        terminate_process_group(&mut child);
                        return Err(Error::cancelled("turn cancelled by operator"));
                    }
                }
                if Instant::now() >= deadline {
                    terminate_process_group(&mut child);
                    wait_handle_grace(&err_handle, TIMEOUT_STDERR_GRACE);
                    let tail = summarize_plugin_stderr(&read_ring(&err_buf), 400);
                    let label = plugin_display_name(program);
                    return Err(Error::timeout(if tail.is_empty() {
                        format!("engine timed out: {label}")
                    } else {
                        format!("engine timed out ({label}): {tail}")
                    }));
                }
                thread::sleep(Duration::from_millis(poll_ms));
                poll_ms = (poll_ms * 2).min(15);
            }
        }
    };

    let flush_deadline = Instant::now() + PIPE_FLUSH_GRACE;
    while !(out_handle.is_finished() && err_handle.is_finished()) && Instant::now() < flush_deadline
    {
        thread::sleep(Duration::from_millis(5));
    }
    if out_handle.is_finished() {
        let _ = out_handle.join();
    }
    if err_handle.is_finished() {
        let _ = err_handle.join();
    }
    forward_stream();

    let stdout = read_ring(&out_buf);
    let stderr = read_ring(&err_buf);
    if status.success() {
        return Ok(stdout);
    }
    let tail = summarize_plugin_stderr(&stderr, 400);
    let label = plugin_display_name(program);
    let prefix = match status.code() {
        Some(code) => format!("engine exited with code {code} ({label})"),
        None => format!("engine exited on signal ({label})"),
    };
    Err(Error::msg(if tail.is_empty() {
        prefix
    } else {
        format!("{prefix}: {tail}")
    }))
}

fn wait_handle_grace(handle: &thread::JoinHandle<()>, grace: Duration) {
    let deadline = Instant::now() + grace;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
}

fn push_ring(ring: &mut VecDeque<u8>, bytes: &[u8], cap: usize) {
    if cap == 0 {
        return;
    }
    if bytes.len() >= cap {
        ring.clear();
        ring.extend(&bytes[bytes.len() - cap..]);
        return;
    }
    let overflow = ring.len().saturating_add(bytes.len()).saturating_sub(cap);
    if overflow > 0 {
        ring.drain(..overflow);
    }
    ring.extend(bytes);
}

fn drain_capped<R: Read + Send + 'static>(
    mut reader: R,
    cap: usize,
    sink: Arc<Mutex<VecDeque<u8>>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 8_192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut buf = sink.lock().expect("pipe buffer lock poisoned");
                    push_ring(&mut buf, &chunk[..n], cap);
                }
            }
        }
    })
}

enum PluginStreamEvent {
    Partial(String),
    Progress(TurnProgress),
}

/// Line-oriented stdout drain for streaming plugins: `{"partial": "..."}` and
/// `{"progress": {...}}` lines (without a `"response"` field) are forwarded through `events`
/// (and kept out of the final output buffer); every other line is buffered in O(1) amortized
/// ring storage with a hard line-length bound.
fn drain_lines_with_partials<R: Read + Send + 'static>(
    reader: R,
    cap: usize,
    sink: Arc<Mutex<VecDeque<u8>>>,
    events: mpsc::Sender<PluginStreamEvent>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read_res = (&mut reader)
                .take(MAX_STREAM_LINE_BYTES)
                .read_until(b'\n', &mut line);
            match read_res {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed_start = line
                        .iter()
                        .position(|b| !b.is_ascii_whitespace())
                        .map_or(&line[..], |i| &line[i..]);
                    let maybe_stream_json = trimmed_start.starts_with(b"{")
                        && (trimmed_start
                            .windows(b"\"partial\"".len())
                            .any(|w| w == b"\"partial\"")
                            || trimmed_start
                                .windows(b"\"progress\"".len())
                                .any(|w| w == b"\"progress\""));
                    if maybe_stream_json {
                        if let Ok(v) = serde_json::from_slice::<Value>(trimmed_start) {
                            if v.get("response").is_none() {
                                if let Some(text) = v.get("partial").and_then(Value::as_str) {
                                    let _ =
                                        events.send(PluginStreamEvent::Partial(text.to_string()));
                                    continue;
                                }
                                if let Some(prog_val) = v.get("progress") {
                                    if let Ok(prog) =
                                        serde_json::from_value::<TurnProgress>(prog_val.clone())
                                    {
                                        let _ = events.send(PluginStreamEvent::Progress(prog));
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    let mut buf = sink.lock().expect("pipe buffer lock poisoned");
                    push_ring(&mut buf, &line, cap);
                }
            }
        }
    })
}

fn read_ring(buf: &Mutex<VecDeque<u8>>) -> String {
    let guard = buf.lock().expect("pipe buffer lock poisoned");
    let (a, b) = guard.as_slices();
    let mut flat = Vec::with_capacity(guard.len());
    flat.extend_from_slice(a);
    flat.extend_from_slice(b);
    String::from_utf8_lossy(&flat).into_owned()
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        text.chars().skip(count - max_chars).collect()
    }
}

/// True when a plugin stderr line is a live `[HH:MM:SS] ...` progress trace rather than an error.
fn is_progress_trace_line(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() >= 11
        && b[0] == b'['
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3] == b':'
        && b[4].is_ascii_digit()
        && b[5].is_ascii_digit()
        && b[6] == b':'
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
        && b[9] == b']'
        && b[10] == b' '
}

/// Extract concise error detail from plugin stderr, dropping `[HH:MM:SS]` live command traces
/// whenever actual error lines are present so external channels never get raw bash trace dumps.
fn summarize_plugin_stderr(stderr: &str, max_chars: usize) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let error_lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|ln| !ln.is_empty() && !is_progress_trace_line(ln))
        .collect();
    if !error_lines.is_empty() {
        return tail_chars(&error_lines.join("\n"), max_chars);
    }
    tail_chars(trimmed, max_chars)
}

/// Compact engine label for error summaries (e.g. `codex` for `.../engines/codex/run`) so
/// absolute host filesystem paths are not leaked into outbound channel notices.
fn plugin_display_name(program: &Path) -> String {
    let file = program
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("engine");
    if file == "run" {
        if let Some(parent) = program
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
        {
            return parent.to_string();
        }
    }
    file.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_output_supports_json_preamble_and_plain_text() {
        let j = parse_plugin_output(
            r#"{"response":"ok","session_id":"s-9","served_model":"neon"}"#,
            Some("old"),
        );
        assert_eq!(j.response, "ok");
        assert_eq!(j.session_id.as_deref(), Some("s-9"));
        assert_eq!(j.served_model.as_deref(), Some("neon"));

        let p = parse_plugin_output("plain text", Some("keep"));
        assert_eq!(p.response, "plain text");
        assert_eq!(p.session_id.as_deref(), Some("keep"));

        // Warning preamble before final JSON line must still parse cleanly.
        let with_warn = parse_plugin_output(
            "Warning: experimental flag enabled\n{\"response\":\"Hello world\",\"session_id\":\"s-2\"}\n",
            None,
        );
        assert_eq!(with_warn.response, "Hello world");
        assert_eq!(with_warn.session_id.as_deref(), Some("s-2"));

        // Streamed JSONL: earlier partial lines are ignored; the final turn line wins.
        let s = parse_plugin_output(
            "{\"partial\":\"Hel\"}\n{\"partial\":\"Hello\"}\n{\"response\":\"Hello world\",\"session_id\":\"s-2\"}\n",
            None,
        );
        assert_eq!(s.response, "Hello world");
        assert_eq!(s.session_id.as_deref(), Some("s-2"));
    }

    #[test]
    fn push_ring_keeps_exact_tail_without_exceeding_cap() {
        let mut ring = VecDeque::new();
        push_ring(&mut ring, b"abcdef", 4);
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), b"cdef");
        push_ring(&mut ring, b"gh", 4);
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), b"efgh");
    }

    #[test]
    fn plugin_stderr_summary_drops_progress_traces_and_host_paths() {
        let raw = concat!(
            "[04:08:44] bash: /usr/bin/bash -lc \"rg -n 'MENTION' /secret/path\"\n",
            "[04:08:44] bash done (exit=0): /usr/bin/bash -lc \"rg -n 'MENTION'\"\n",
            "no agent_message in codex output\n",
        );
        assert_eq!(
            summarize_plugin_stderr(raw, 400),
            "no agent_message in codex output"
        );
        assert_eq!(
            plugin_display_name(Path::new("/home/user/agent/plugins/engines/codex/run")),
            "codex"
        );
        assert_eq!(
            plugin_display_name(Path::new("/usr/local/bin/custom-engine")),
            "custom-engine"
        );
    }
}
