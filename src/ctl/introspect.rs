//! Live self-introspection and working-memory curation (`status`, `daemons`, `sessions`, `session`).

use super::next_flag_value;
use super::ops::collect_declared_config_files_from;
use crate::api_engine::ApiProtocol;
use crate::error::{Error, Result};
use crate::store::{
    create_private_dirs, discover_plugins, discover_tool_plugins, host_name, is_pid_alive, next_id,
    now_ms, parse_env_file, sanitize_endpoint_url, write_json_atomic, Address, EventLog,
    InboxSpool, Layout, PluginKind, ThreadConfig, ThreadRecord, ThreadStore, TimerStore,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

const TAIL_SCAN_CHUNK_BYTES: usize = 64 * 1024;

fn live_ready_snapshot(layout: &Layout) -> Option<(u64, Value)> {
    let val: Value = fs::read_to_string(layout.ready_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())?;
    let pid = val.get("pid").and_then(Value::as_u64)?;
    let pid32 = u32::try_from(pid).ok()?;
    is_pid_alive(pid32).then_some((pid, val))
}

pub(super) fn status_value(layout: &Layout, current_addr: Option<&str>) -> Value {
    let live_ready = live_ready_snapshot(layout);
    let pid = live_ready.as_ref().map(|(p, _)| *p);
    let ready = live_ready.as_ref().map(|(_, v)| v);
    let started_ms = ready.and_then(|v| v.get("started_ms").and_then(Value::as_u64));
    let uptime_ms = started_ms.map(|s| now_ms().saturating_sub(s));
    let version = ready
        .and_then(|v| v.get("version").and_then(Value::as_str))
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let default_runtime = ready
        .and_then(|v| v.get("runtime").cloned())
        .unwrap_or(Value::Null);
    let name = ready
        .and_then(|v| v.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| layout.resolve_env(&["COOK_NAME"]));
    let host = ready
        .and_then(|v| v.get("host").cloned())
        .unwrap_or_else(|| {
            json!({
                "hostname": host_name(),
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
            })
        });
    let mut workdir = ready
        .and_then(|v| v.get("workdir").cloned())
        .unwrap_or_else(|| json!(layout.resolve_workdir()));
    let mut subagents = ready
        .and_then(|v| v.get("subagents").cloned())
        .unwrap_or_else(|| layout.subagent_config());
    let binary = ready
        .and_then(|v| v.get("binary").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|p| p.display().to_string())
        });
    let source_dir = ready
        .and_then(|v| v.get("source_dir").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            std::env::var("COOK_SOURCE_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            let compiled = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            compiled.is_dir().then(|| compiled.display().to_string())
        });

    let thread_store = ThreadStore::new(layout.threads_dir());
    let current_thread = current_addr
        .and_then(|raw| Address::try_new(raw).ok())
        .and_then(|addr| thread_store.load(&addr).ok().flatten());
    let thread_config = current_thread.as_ref().and_then(|t| t.config.clone());
    let runtime = apply_thread_config_to_status_runtime(
        default_runtime.clone(),
        thread_config.as_ref(),
        &mut workdir,
        &mut subagents,
    );
    let last_served_model = current_thread
        .as_ref()
        .and_then(|t| t.last_model.clone())
        .or_else(|| latest_thread_model(layout));

    let engine_plugins = discover_plugins(layout, PluginKind::Engine);
    let comms_plugins = discover_plugins(layout, PluginKind::Comms);
    let tool_plugins = discover_tool_plugins(layout);
    let engines: Vec<String> = engine_plugins.iter().map(|p| p.name.clone()).collect();
    let comms: Vec<String> = comms_plugins.iter().map(|p| p.name.clone()).collect();
    let tools: Vec<String> = tool_plugins.iter().map(|p| p.name.clone()).collect();

    let mut all_plugins = engine_plugins;
    all_plugins.extend(comms_plugins);
    all_plugins.extend(tool_plugins);

    let memory_events = EventLog::open(layout.event_log_path()).last_seq();
    let mut candidate_files: Vec<String> = [
        "identity.md",
        "system.md",
        "memory.md",
        "daemons.json",
        ".env",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    candidate_files.extend(collect_declared_config_files_from(&all_plugins));
    candidate_files.sort();
    candidate_files.dedup();
    let workspace_files: Vec<String> = candidate_files
        .into_iter()
        .filter(|name| layout.root().join(name).is_file())
        .collect();
    let env_keys: Vec<String> = parse_env_file(&layout.env_path()).into_keys().collect();
    let workers = summarize_workers(layout);
    let active_turns = read_active_turns(layout, pid);
    let daemons = read_daemons_snapshot(layout);

    let current_target = fs::read_link(layout.current_bin()).ok();
    let previous_target = fs::read_link(layout.previous_bin()).ok();
    let can_rollback = previous_target.as_ref().is_some_and(|prev| {
        current_target.as_ref() != Some(prev) && layout.previous_bin().exists()
    });

    let mut out = json!({
        "running": pid.is_some(),
        "version": version,
        "name": name,
        "host": host,
        "pid": pid,
        "started_ms": started_ms,
        "uptime_ms": uptime_ms,
        "root": layout.root(),
        "workdir": workdir,
        "runtime": runtime,
        "subagents": subagents,
        "last_served_model": last_served_model,
        "current_addr": current_addr,
        "active_turns": active_turns,
        "daemons": daemons,
        "self_mod": {
            "binary": binary,
            "current_symlink": current_target.map(|p| p.display().to_string()),
            "previous_symlink": previous_target.map(|p| p.display().to_string()),
            "can_rollback": can_rollback,
            "source_dir": source_dir,
            "check_cmd": "cook ctl check",
            "promote_cmd": "cook ctl promote <new-bin> --addr \"$COOK_ADDR\" --note \"<summary>\"",
        },
        "workspace": {
            "files": workspace_files,
            "env_keys": env_keys,
        },
        "workers": workers,
        "pending_inbox": InboxSpool::new(layout.inbox_dir()).count(),
        "threads": thread_store.count(),
        "pending_timers": TimerStore::new(layout.timers_dir()).count(),
        "memory_events": memory_events,
        "engine_plugins": engines,
        "comms_plugins": comms,
        "tool_plugins": tools,
    });
    if let Some(cfg) = thread_config {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("thread_config".into(), json!(cfg));
            obj.insert("default_runtime".into(), default_runtime);
        }
    }
    out
}

fn apply_thread_config_to_status_runtime(
    mut runtime: Value,
    thread_cfg: Option<&ThreadConfig>,
    workdir: &mut Value,
    subagents: &mut Value,
) -> Value {
    let Some(cfg) = thread_cfg else {
        return runtime;
    };
    if let Some(wd) = cfg.workdir.as_ref() {
        *workdir = json!(wd);
    }
    if cfg.subagent_engine.is_some()
        || cfg.subagent_model.is_some()
        || cfg.subagent_effort.is_some()
    {
        if !subagents.is_object() {
            *subagents = json!({});
        }
        if let Some(map) = subagents.as_object_mut() {
            if let Some(e) = cfg.subagent_engine.as_deref() {
                map.insert("engine".into(), json!(e));
            }
            if let Some(m) = cfg.subagent_model.as_deref() {
                map.insert("model".into(), json!(m));
            }
            if let Some(ef) = cfg.subagent_effort.as_deref() {
                map.insert("effort".into(), json!(ef));
            }
        }
    }
    if !runtime.is_object() {
        runtime = json!({});
    }
    if let Some(map) = runtime.as_object_mut() {
        let default_eng = map
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(eng) = cfg.engine.as_deref() {
            let eng_lc = eng.to_ascii_lowercase();
            if eng_lc != default_eng {
                map.insert("engine".into(), json!(eng_lc));
                if ApiProtocol::from_engine_name(&eng_lc).is_some() {
                    map.insert("kind".into(), json!("api"));
                } else if eng_lc == "command" {
                    map.insert("kind".into(), json!("command"));
                    map.remove("api_url");
                } else {
                    map.insert("kind".into(), json!("plugin"));
                    map.remove("api_url");
                }
                if cfg.model.is_none() {
                    map.remove("model");
                }
                if cfg.effort.is_none() {
                    map.remove("effort");
                }
                if cfg.service_tier.is_none() {
                    map.remove("service_tier");
                }
                if cfg.api_url.is_none() {
                    map.remove("api_url");
                }
            }
        }
        if let Some(m) = cfg.model.as_deref() {
            map.insert("model".into(), json!(m));
        }
        if let Some(ef) = cfg.effort.as_deref() {
            map.insert("effort".into(), json!(ef));
        }
        if let Some(tier) = cfg.service_tier.as_deref() {
            map.insert("service_tier".into(), json!(tier));
        }
        if let Some(url) = cfg.api_url.as_deref() {
            map.insert("api_url".into(), json!(sanitize_endpoint_url(url)));
        }
        if let Some(steps) = cfg.max_tool_steps {
            map.insert("max_tool_steps".into(), json!(steps));
        }
        if let Some(secs) = cfg.turn_timeout_secs {
            map.insert("turn_timeout_secs".into(), json!(secs));
        }
        if let Some(toks) = cfg.max_tokens {
            map.insert("max_tokens".into(), json!(toks));
        }
        if let Some(chars) = cfg.max_history_chars {
            map.insert("max_history_chars".into(), json!(chars));
        }
    }
    runtime
}

pub(super) fn daemons_value(layout: &Layout) -> Value {
    let snap = read_daemons_snapshot(layout);
    let daemons = snap
        .get("daemons")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    json!({
        "supervisor_pid": snap.get("supervisor_pid").cloned().unwrap_or(Value::Null),
        "updated_ms": snap.get("updated_ms").cloned().unwrap_or(Value::Null),
        "config_path": layout.daemons_config_path(),
        "logs_dir": layout.logs_dir(),
        "count": daemons.len(),
        "daemons": daemons,
    })
}

fn read_daemons_snapshot(layout: &Layout) -> Value {
    let Some(val) = fs::read_to_string(layout.daemons_state_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return json!({ "supervisor_pid": Value::Null, "daemons": [] });
    };
    let sup_alive = val
        .get("supervisor_pid")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .is_some_and(is_pid_alive);
    if !sup_alive {
        return json!({ "supervisor_pid": Value::Null, "daemons": [] });
    }
    val
}

fn read_active_turns(layout: &Layout, ready_pid: Option<u64>) -> Vec<Value> {
    if ready_pid.is_none() {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(layout.active_turns_path()) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    if let (Some(rp), Some(ap)) = (ready_pid, val.get("pid").and_then(Value::as_u64)) {
        if rp != ap {
            return Vec::new();
        }
    }
    val.get("active")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

struct SessionStats {
    msgs: usize,
    chars: usize,
    usage: Option<Value>,
}

fn session_file_stats(layout: &Layout, session_id: &str) -> Option<SessionStats> {
    let path = layout.session_path(session_id);
    let raw = fs::read_to_string(path).ok()?;
    let chars = raw.len();
    let val: Value = serde_json::from_str(&raw).ok()?;
    let msgs = val
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let usage = val.get("usage").filter(|u| !u.is_null()).cloned();
    Some(SessionStats { msgs, chars, usage })
}

enum SessionCandidate {
    Stored {
        rec: Box<ThreadRecord>,
        active: Option<Value>,
    },
    ActiveOnly {
        addr: String,
        active: Value,
    },
}

pub(super) fn sessions_value(
    layout: &Layout,
    args: &[String],
    current_addr: Option<&str>,
) -> Result<Value> {
    let mut only_active = false;
    let mut limit: usize = 50;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--active" => {
                only_active = true;
                i += 1;
            }
            "--limit" => {
                let val = next_flag_value(args, &mut i, "--limit")?;
                limit = val
                    .parse::<usize>()
                    .map_err(|_| Error::invalid_input("--limit must be a positive integer"))?
                    .clamp(1, 500);
            }
            other => {
                return Err(Error::invalid_input(format!(
                    "unknown sessions option: {other}\nusage: cook ctl sessions [--active] [--limit N]"
                )));
            }
        }
    }

    let ready_pid = live_ready_snapshot(layout).map(|(p, _)| p);
    let active_turns = read_active_turns(layout, ready_pid);
    let mut active_by_addr: BTreeMap<String, Value> = BTreeMap::new();
    for item in active_turns {
        if let Some(addr) = item.get("addr").and_then(Value::as_str) {
            active_by_addr.insert(addr.to_string(), item);
        }
    }

    let stored = ThreadStore::new(layout.threads_dir()).list()?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates: Vec<(bool, u64, SessionCandidate)> = Vec::new();

    for rec in stored {
        let addr_str = rec.addr.to_string();
        seen.insert(addr_str.clone());
        let active = active_by_addr.get(&addr_str).cloned();
        let in_flight = active.is_some();
        if only_active && !in_flight {
            continue;
        }
        let sort_ts = active
            .as_ref()
            .and_then(|a| a.get("started_ms").and_then(Value::as_u64))
            .unwrap_or(rec.updated_ms);
        candidates.push((
            in_flight,
            sort_ts,
            SessionCandidate::Stored {
                rec: Box::new(rec),
                active,
            },
        ));
    }

    for (addr_str, active) in &active_by_addr {
        if seen.contains(addr_str) {
            continue;
        }
        let started = active
            .get("started_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        candidates.push((
            true,
            started,
            SessionCandidate::ActiveOnly {
                addr: addr_str.clone(),
                active: active.clone(),
            },
        ));
    }

    // Sort and apply `--limit` BEFORE reading potentially large session transcript JSONs.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let total = candidates.len();
    let sessions: Vec<Value> = candidates
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| match item {
            SessionCandidate::Stored { rec, active } => {
                let in_flight = active.is_some();
                let stats = rec
                    .session_id
                    .as_deref()
                    .and_then(|sid| session_file_stats(layout, sid));
                json!({
                    "addr": rec.addr,
                    "session_id": rec.session_id,
                    "engine": rec.engine,
                    "last_model": rec.last_model,
                    "config": rec.config,
                    "updated_ms": rec.updated_ms,
                    "in_flight": in_flight,
                    "in_flight_since_ms": active.as_ref().and_then(|a| a.get("started_ms").and_then(Value::as_u64)),
                    "in_flight_sender": active.as_ref().and_then(|a| a.get("sender").and_then(Value::as_str)),
                    "in_flight_trust": active.as_ref().and_then(|a| a.get("trust").and_then(Value::as_str)),
                    "in_flight_preview": active.as_ref().and_then(|a| a.get("prompt_preview").and_then(Value::as_str)),
                    "queued": active.as_ref().and_then(|a| a.get("queued").and_then(Value::as_u64)).unwrap_or(0),
                    "message_count": stats.as_ref().map(|s| s.msgs),
                    "history_chars": stats.as_ref().map(|s| s.chars),
                    "usage": stats.and_then(|s| s.usage).or(rec.usage),
                })
            }
            SessionCandidate::ActiveOnly { addr, active } => {
                let started = active
                    .get("started_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                json!({
                    "addr": addr,
                    "session_id": Value::Null,
                    "last_model": Value::Null,
                    "updated_ms": started,
                    "in_flight": true,
                    "in_flight_since_ms": started,
                    "in_flight_sender": active.get("sender").and_then(Value::as_str),
                    "in_flight_trust": active.get("trust").and_then(Value::as_str),
                    "in_flight_preview": active.get("prompt_preview").and_then(Value::as_str),
                    "queued": active.get("queued").and_then(Value::as_u64).unwrap_or(0),
                    "message_count": Value::Null,
                    "history_chars": Value::Null,
                    "usage": Value::Null,
                })
            }
        })
        .collect();

    Ok(json!({
        "current_addr": current_addr,
        "active_count": active_by_addr.len(),
        "total": total,
        "sessions": sessions,
    }))
}

/// Dispatch `cook ctl session <config|reset|compact|fork|addr|id ...>`.
pub(super) fn session_command_value(layout: &Layout, args: &[String]) -> Result<Value> {
    match args.first().map(String::as_str) {
        Some("config") => session_config_value(layout, &args[1..]),
        Some("reset") => session_reset_value(layout, &args[1..]),
        Some("compact") => session_compact_value(layout, &args[1..]),
        Some("fork") => session_fork_value(layout, &args[1..]),
        _ => session_detail_value(layout, args),
    }
}

pub(super) const SESSION_CONFIG_USAGE: &str = "\
usage: cook ctl session config <addr> [options]
  --engine <name|inherit>            Native API (openai-responses, openai, anthropic) or plugin (claude, codex, pi, ...)
  --model <id|inherit>               Any model ID accepted by the engine/provider
  --effort <level|inherit>           Reasoning effort (none, off, minimal, low, medium, high, xhigh, max)
  --service-tier <tier|inherit>      OpenAI service tier (fast, priority, flex, auto)
  --api-url <url|inherit>            Custom base URL for OpenAI/Anthropic-compatible providers
  --api-key-env <VAR|inherit>        Env/.env variable name holding the API key (never a raw secret)
  --fallback-engine <name|inherit>   Per-thread 1-hop failover engine
  --fallback-model <id|inherit>      Per-thread 1-hop failover model
  --fallback-effort <level|inherit>  Per-thread 1-hop failover effort
  --workdir <path|inherit>           Per-thread bash/tool working directory
  --subagent-engine <name|inherit>   Engine used by subagents spawned from this thread
  --subagent-model <id|inherit>      Model used by subagents spawned from this thread
  --subagent-effort <level|inherit>  Effort used by subagents spawned from this thread
  --max-tool-steps <N|inherit>       Per-turn tool loop step budget
  --turn-timeout-secs <N|inherit>    Per-turn wall-clock timeout in seconds
  --max-tokens <N|inherit>           Per-turn max output tokens
  --max-history-chars <N|inherit>    Context trim budget in chars (>= 12000)
  --system-append <text|inherit>     Extra thread-scoped instructions appended to system prompt
  --ephemeral <true|false|inherit>   Stateless one-shot mode (fresh session every turn)
  --include-memory-md <bool|inherit> Include/omit L0 memory.md in this thread's system prompt
  --parent-addr <addr|inherit>       Parent thread address for forked/inline-reply threads
  --stream <true|false|inherit>      Enable/disable partial streaming previews on this thread
  --reset                            Clear all per-thread overrides back to agent defaults
  (Use `inherit`, `default`, or `clear` to unset an individual field.)";

fn available_engine_names(layout: &Layout) -> Vec<String> {
    let mut names: Vec<String> = vec![
        "anthropic".into(),
        "openai".into(),
        "openai-responses".into(),
    ];
    if layout.resolve_env(&["COOK_COMMAND"]).is_some() {
        names.push("command".into());
    }
    for plugin in discover_plugins(layout, PluginKind::Engine) {
        if plugin.entrypoint("run").is_some() && !names.iter().any(|n| n == &plugin.name) {
            names.push(plugin.name);
        }
    }
    names.sort();
    names
}

fn validate_engine_name(layout: &Layout, raw: &str, flag: &str) -> Result<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return Err(Error::invalid_input(format!("{flag} must be non-empty")));
    }
    if ApiProtocol::from_engine_name(&clean).is_some() || clean == "command" {
        return Ok(clean);
    }
    let plugins = discover_plugins(layout, PluginKind::Engine);
    if plugins
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&clean) && p.entrypoint("run").is_some())
    {
        return Ok(clean);
    }
    let available = available_engine_names(layout).join(", ");
    Err(Error::invalid_input(format!(
        "unknown engine {clean:?} for {flag}; available engines: {available}"
    )))
}

fn is_clear_keyword(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "inherit" | "default" | "clear"
    )
}

fn parse_bool_flag(raw: &str, flag: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(Error::invalid_input(format!(
            "{flag} expects true|false|inherit, got {raw:?}"
        ))),
    }
}

fn validate_http_url(raw: &str, flag: &str) -> Result<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| {
            Error::invalid_input(format!(
                "{flag} must start with http:// or https://, got {raw:?}"
            ))
        })?;
    if rest.is_empty() || rest.starts_with('/') || rest.chars().any(char::is_whitespace) {
        return Err(Error::invalid_input(format!(
            "{flag} must be a valid URL without whitespace, got {raw:?}"
        )));
    }
    Ok(trimmed.to_string())
}

enum ConfigOp {
    Reset,
    Engine(Option<String>),
    Model(Option<String>),
    Effort(Option<String>),
    ServiceTier(Option<String>),
    ApiUrl(Option<String>),
    ApiKeyEnv(Option<String>),
    FallbackEngine(Option<String>),
    FallbackModel(Option<String>),
    FallbackEffort(Option<String>),
    Workdir(Option<PathBuf>),
    SubagentEngine(Option<String>),
    SubagentModel(Option<String>),
    SubagentEffort(Option<String>),
    MaxToolSteps(Option<usize>),
    TurnTimeoutSecs(Option<u64>),
    MaxTokens(Option<u32>),
    MaxHistoryChars(Option<usize>),
    SystemAppend(Option<String>),
    Ephemeral(Option<bool>),
    IncludeMemoryMd(Option<bool>),
    ParentAddr(Option<Address>),
    Stream(Option<bool>),
}

fn parse_opt_text(raw: &str, flag: &str) -> Result<Option<String>> {
    if is_clear_keyword(raw) {
        return Ok(None);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input(format!(
            "{flag} must be non-empty (use `inherit` to clear)"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

fn session_config_value(layout: &Layout, args: &[String]) -> Result<Value> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        return Err(Error::invalid_input(SESSION_CONFIG_USAGE));
    }
    let addr = Address::try_new(&args[0])?;
    let mut ops: Vec<ConfigOp> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--reset" => {
                ops.push(ConfigOp::Reset);
                i += 1;
            }
            "--engine" => {
                let raw = next_flag_value(args, &mut i, "--engine")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(validate_engine_name(layout, raw, "--engine")?)
                };
                ops.push(ConfigOp::Engine(val));
            }
            "--model" => {
                let raw = next_flag_value(args, &mut i, "--model")?;
                ops.push(ConfigOp::Model(parse_opt_text(raw, "--model")?));
            }
            "--effort" => {
                let raw = next_flag_value(args, &mut i, "--effort")?;
                ops.push(ConfigOp::Effort(parse_opt_text(raw, "--effort")?));
            }
            "--service-tier" => {
                let raw = next_flag_value(args, &mut i, "--service-tier")?;
                ops.push(ConfigOp::ServiceTier(parse_opt_text(
                    raw,
                    "--service-tier",
                )?));
            }
            "--api-url" => {
                let raw = next_flag_value(args, &mut i, "--api-url")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(validate_http_url(raw, "--api-url")?)
                };
                ops.push(ConfigOp::ApiUrl(val));
            }
            "--api-key-env" => {
                let raw = next_flag_value(args, &mut i, "--api-key-env")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    ThreadConfig::validate_api_key_env(raw)?;
                    Some(raw.trim().to_string())
                };
                ops.push(ConfigOp::ApiKeyEnv(val));
            }
            "--fallback-engine" => {
                let raw = next_flag_value(args, &mut i, "--fallback-engine")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(validate_engine_name(layout, raw, "--fallback-engine")?)
                };
                ops.push(ConfigOp::FallbackEngine(val));
            }
            "--fallback-model" => {
                let raw = next_flag_value(args, &mut i, "--fallback-model")?;
                ops.push(ConfigOp::FallbackModel(parse_opt_text(
                    raw,
                    "--fallback-model",
                )?));
            }
            "--fallback-effort" => {
                let raw = next_flag_value(args, &mut i, "--fallback-effort")?;
                ops.push(ConfigOp::FallbackEffort(parse_opt_text(
                    raw,
                    "--fallback-effort",
                )?));
            }
            "--workdir" => {
                let raw = next_flag_value(args, &mut i, "--workdir")?;
                let val = parse_opt_text(raw, "--workdir")?.map(PathBuf::from);
                ops.push(ConfigOp::Workdir(val));
            }
            "--subagent-engine" => {
                let raw = next_flag_value(args, &mut i, "--subagent-engine")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(validate_engine_name(layout, raw, "--subagent-engine")?)
                };
                ops.push(ConfigOp::SubagentEngine(val));
            }
            "--subagent-model" => {
                let raw = next_flag_value(args, &mut i, "--subagent-model")?;
                ops.push(ConfigOp::SubagentModel(parse_opt_text(
                    raw,
                    "--subagent-model",
                )?));
            }
            "--subagent-effort" => {
                let raw = next_flag_value(args, &mut i, "--subagent-effort")?;
                ops.push(ConfigOp::SubagentEffort(parse_opt_text(
                    raw,
                    "--subagent-effort",
                )?));
            }
            "--max-tool-steps" => {
                let raw = next_flag_value(args, &mut i, "--max-tool-steps")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    let n = raw
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| {
                            Error::invalid_input("--max-tool-steps must be a positive integer")
                        })?;
                    Some(n)
                };
                ops.push(ConfigOp::MaxToolSteps(val));
            }
            "--turn-timeout-secs" => {
                let raw = next_flag_value(args, &mut i, "--turn-timeout-secs")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    let n = raw
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| {
                            Error::invalid_input("--turn-timeout-secs must be a positive integer")
                        })?;
                    Some(n)
                };
                ops.push(ConfigOp::TurnTimeoutSecs(val));
            }
            "--max-tokens" => {
                let raw = next_flag_value(args, &mut i, "--max-tokens")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    let n = raw
                        .trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|&v| v > 0)
                        .ok_or_else(|| {
                            Error::invalid_input("--max-tokens must be a positive integer")
                        })?;
                    Some(n)
                };
                ops.push(ConfigOp::MaxTokens(val));
            }
            "--max-history-chars" => {
                let raw = next_flag_value(args, &mut i, "--max-history-chars")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    let n = raw
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|&v| v >= 12_000)
                        .ok_or_else(|| {
                            Error::invalid_input("--max-history-chars must be an integer >= 12000")
                        })?;
                    Some(n)
                };
                ops.push(ConfigOp::MaxHistoryChars(val));
            }
            "--system-append" => {
                let raw = next_flag_value(args, &mut i, "--system-append")?;
                ops.push(ConfigOp::SystemAppend(parse_opt_text(
                    raw,
                    "--system-append",
                )?));
            }
            "--ephemeral" => {
                let raw = next_flag_value(args, &mut i, "--ephemeral")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(parse_bool_flag(raw, "--ephemeral")?)
                };
                ops.push(ConfigOp::Ephemeral(val));
            }
            "--include-memory-md" => {
                let raw = next_flag_value(args, &mut i, "--include-memory-md")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(parse_bool_flag(raw, "--include-memory-md")?)
                };
                ops.push(ConfigOp::IncludeMemoryMd(val));
            }
            "--parent-addr" => {
                let raw = next_flag_value(args, &mut i, "--parent-addr")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(Address::try_new(raw)?)
                };
                ops.push(ConfigOp::ParentAddr(val));
            }
            "--stream" => {
                let raw = next_flag_value(args, &mut i, "--stream")?;
                let val = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(parse_bool_flag(raw, "--stream")?)
                };
                ops.push(ConfigOp::Stream(val));
            }
            "-h" | "--help" => {
                return Err(Error::invalid_input(SESSION_CONFIG_USAGE));
            }
            other => {
                return Err(Error::invalid_input(format!(
                    "unknown session config option: {other}\n\n{SESSION_CONFIG_USAGE}"
                )));
            }
        }
    }

    let store = ThreadStore::new(layout.threads_dir());
    let available = available_engine_names(layout);
    let (updated, rec) = if ops.is_empty() {
        (false, store.load(&addr)?)
    } else {
        let saved = store.update_config(&addr, |cfg| {
            for op in &ops {
                match op {
                    ConfigOp::Reset => *cfg = ThreadConfig::default(),
                    ConfigOp::Engine(v) => cfg.engine.clone_from(v),
                    ConfigOp::Model(v) => cfg.model.clone_from(v),
                    ConfigOp::Effort(v) => cfg.effort.clone_from(v),
                    ConfigOp::ServiceTier(v) => cfg.service_tier.clone_from(v),
                    ConfigOp::ApiUrl(v) => cfg.api_url.clone_from(v),
                    ConfigOp::ApiKeyEnv(v) => cfg.api_key_env.clone_from(v),
                    ConfigOp::FallbackEngine(v) => cfg.fallback_engine.clone_from(v),
                    ConfigOp::FallbackModel(v) => cfg.fallback_model.clone_from(v),
                    ConfigOp::FallbackEffort(v) => cfg.fallback_effort.clone_from(v),
                    ConfigOp::Workdir(v) => cfg.workdir.clone_from(v),
                    ConfigOp::SubagentEngine(v) => cfg.subagent_engine.clone_from(v),
                    ConfigOp::SubagentModel(v) => cfg.subagent_model.clone_from(v),
                    ConfigOp::SubagentEffort(v) => cfg.subagent_effort.clone_from(v),
                    ConfigOp::MaxToolSteps(v) => cfg.max_tool_steps = *v,
                    ConfigOp::TurnTimeoutSecs(v) => cfg.turn_timeout_secs = *v,
                    ConfigOp::MaxTokens(v) => cfg.max_tokens = *v,
                    ConfigOp::MaxHistoryChars(v) => cfg.max_history_chars = *v,
                    ConfigOp::SystemAppend(v) => cfg.system_append.clone_from(v),
                    ConfigOp::Ephemeral(v) => cfg.ephemeral = *v,
                    ConfigOp::IncludeMemoryMd(v) => cfg.include_memory_md = *v,
                    ConfigOp::ParentAddr(v) => cfg.parent_addr.clone_from(v),
                    ConfigOp::Stream(v) => cfg.stream = *v,
                }
            }
            Ok(())
        })?;
        (true, Some(saved))
    };

    let mut warnings: Vec<String> = Vec::new();
    if let Some(cfg) = rec.as_ref().and_then(|r| r.config.as_ref()) {
        if let Some(key_var) = cfg.api_key_env.as_deref() {
            if layout.resolve_env(&[key_var]).is_none() {
                warnings.push(format!(
                    "api_key_env {key_var:?} is not currently set in process env or .env"
                ));
            }
        }
        if (cfg.api_url.is_some() || cfg.api_key_env.is_some()) && cfg.model.is_none() {
            warnings.push(
                "custom api_url/api_key_env is set without --model; set --model <id> before running a turn"
                    .into(),
            );
        }
        if let Some(wd) = cfg.workdir.as_ref() {
            if !wd.is_dir() {
                warnings.push(format!(
                    "workdir {} does not currently exist on disk",
                    wd.display()
                ));
            }
        }
    }

    let mut out = json!({
        "addr": addr,
        "updated": updated,
        "config": rec.as_ref().and_then(|r| r.config.clone()),
        "engine": rec.as_ref().and_then(|r| r.engine.clone()),
        "last_model": rec.as_ref().and_then(|r| r.last_model.clone()),
        "available_engines": available,
    });
    if !warnings.is_empty() {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("warnings".into(), json!(warnings));
        }
    }
    Ok(out)
}

fn session_reset_value(layout: &Layout, args: &[String]) -> Result<Value> {
    let Some(raw_addr) = args.first() else {
        return Err(Error::invalid_input("usage: cook ctl session reset <addr>"));
    };
    let addr = Address::try_new(raw_addr)?;
    let previous_sid = ThreadStore::new(layout.threads_dir()).reset_session(&addr)?;
    Ok(json!({
        "reset": true,
        "addr": addr,
        "previous_session_id": previous_sid,
    }))
}

fn session_compact_value(layout: &Layout, args: &[String]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::invalid_input(
            "usage: cook ctl session compact <addr> <summary...>",
        ));
    }
    let addr = Address::try_new(&args[0])?;
    let summary = args[1..].join(" ");
    if summary.trim().is_empty() {
        return Err(Error::invalid_input("compact summary must be non-empty"));
    }

    let store = ThreadStore::new(layout.threads_dir());
    let prev = store.load(&addr)?;
    let prev_sid = prev.as_ref().and_then(|r| r.session_id.clone());
    if let Some(eng) = prev.as_ref().and_then(|r| r.engine.as_deref()) {
        if crate::api_engine::ApiProtocol::from_engine_name(eng).is_none() {
            return Err(Error::msg(format!(
                "session compact is only supported for native API sessions (thread {addr} uses {eng:?}); use `cook ctl session reset {addr}` instead"
            )));
        }
    }
    let prev_val: Option<Value> = prev_sid
        .as_deref()
        .and_then(|sid| fs::read_to_string(layout.session_path(sid)).ok())
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    if prev_sid.is_some() && prev_val.is_none() {
        return Err(Error::msg(format!(
            "session compact requires a native session file in state/sessions/ (none found for {addr}); use `cook ctl session reset {addr}` for CLI sessions"
        )));
    }
    let prev_system = prev_val
        .as_ref()
        .and_then(|v| v.get("system").and_then(Value::as_str))
        .map(str::to_string);
    // Prefer recorded engine kind over message-shape sniffing so empty Anthropic sessions format cleanly.
    let is_anthropic = match prev
        .as_ref()
        .and_then(|r| r.engine.as_deref())
        .and_then(crate::api_engine::ApiProtocol::from_engine_name)
    {
        Some(crate::api_engine::ApiProtocol::Anthropic) => true,
        Some(
            crate::api_engine::ApiProtocol::OpenAi
            | crate::api_engine::ApiProtocol::OpenAiResponses,
        ) => false,
        None => prev_val
            .as_ref()
            .and_then(|v| v.get("messages").and_then(Value::as_array))
            .and_then(|arr| arr.first())
            .and_then(|m| m.get("content"))
            .is_some_and(Value::is_array),
    };

    let checkpoint_user = "[Context checkpoint curated by agent; full verbatim history remains in L2 state/memory/events.jsonl.]";
    let messages = if is_anthropic {
        vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": checkpoint_user }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": summary }] }),
        ]
    } else {
        vec![
            json!({ "role": "user", "content": checkpoint_user }),
            json!({ "role": "assistant", "content": summary }),
        ]
    };

    let new_sid = next_id("api");
    create_private_dirs(&layout.sessions_dir())?;
    let new_path = layout.session_path(&new_sid);
    write_json_atomic(
        &new_path,
        &json!({
            "system": prev_system,
            "messages": messages,
            "compacted_from": prev_sid,
            "compacted_ms": now_ms(),
        }),
    )?;
    let expected_rev = prev.as_ref().map_or(0, |r| r.revision);
    let next_rev = expected_rev.saturating_add(1);
    let prev_config = prev.as_ref().and_then(|r| r.config.clone());
    let saved = store.save_if_revision(
        &ThreadRecord {
            addr: addr.clone(),
            session_id: Some(new_sid.clone()),
            last_model: prev.as_ref().and_then(|r| r.last_model.clone()),
            updated_ms: now_ms(),
            usage: prev.as_ref().and_then(|r| r.usage.clone()),
            revision: next_rev,
            engine: prev.as_ref().and_then(|r| r.engine.clone()),
            prompt_hash: prev.as_ref().and_then(|r| r.prompt_hash),
            fallback_catchup: prev.and_then(|r| r.fallback_catchup),
            config: prev_config,
        },
        expected_rev,
    )?;
    if !saved {
        return Err(Error::msg(format!(
            "thread {addr} changed concurrently during compaction; retry after active turn settles"
        )));
    }
    Ok(json!({
        "compacted": true,
        "addr": addr,
        "previous_session_id": prev_sid,
        "session_id": new_sid,
        "summary_chars": summary.chars().count(),
    }))
}

fn session_fork_value(layout: &Layout, args: &[String]) -> Result<Value> {
    let mut positionals: Vec<String> = Vec::new();
    let mut at_target: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = next_flag_value(args, &mut i, "--at")?.trim();
                if raw.is_empty() {
                    return Err(Error::invalid_input(
                        "--at requires an event_id or 1-based turn index",
                    ));
                }
                at_target = Some(raw.to_string());
            }
            other if other.starts_with('-') => {
                return Err(Error::invalid_input(format!(
                    "unknown session fork option: {other}\nusage: cook ctl session fork <src-addr> <dst-addr> [--at <event_id|turn>]"
                )));
            }
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }
    if positionals.len() != 2 {
        return Err(Error::invalid_input(
            "usage: cook ctl session fork <src-addr> <dst-addr> [--at <event_id|turn>]",
        ));
    }
    let src_addr = Address::try_new(&positionals[0])?;
    let dst_addr = Address::try_new(&positionals[1])?;
    let store = ThreadStore::new(layout.threads_dir());
    let src_rec = store
        .load(&src_addr)?
        .ok_or_else(|| Error::msg(format!("source thread not found: {src_addr}")))?;
    let src_sid = src_rec
        .session_id
        .as_deref()
        .ok_or_else(|| Error::msg(format!("source thread {src_addr} has no active session")))?;
    let src_path = layout.session_path(src_sid);
    let raw = fs::read_to_string(&src_path).map_err(|err| {
        Error::io(
            format!("reading source session {}", src_path.display()),
            err,
        )
    })?;
    let mut payload: Value = serde_json::from_str(&raw)
        .map_err(|err| Error::json(format!("parsing {}", src_path.display()), err))?;
    let mut forked_at_meta: Option<Value> = None;
    if let Some(ref target) = at_target {
        let marks = payload
            .get("turn_marks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if marks.is_empty() {
            return Err(Error::invalid_input(format!(
                "source session {src_sid} has no recorded turn_marks; omit --at to fork at the latest message"
            )));
        }
        let matched = marks
            .iter()
            .enumerate()
            .find(|(_, m)| m.get("event_id").and_then(Value::as_str) == Some(target.as_str()))
            .or_else(|| {
                target
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|idx| marks.get(idx).map(|m| (idx, m)))
            });
        let Some((mark_idx, mark)) = matched else {
            let ids: Vec<&str> = marks
                .iter()
                .filter_map(|m| m.get("event_id").and_then(Value::as_str))
                .collect();
            return Err(Error::invalid_input(format!(
                "turn mark {target:?} not found in {src_addr} (have {} turn(s): {})",
                marks.len(),
                ids.join(", ")
            )));
        };
        let end_msg_idx = mark
            .get("end_msg_idx")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::msg("corrupted turn_mark missing end_msg_idx"))?;
        let matched_event_id = mark
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(obj) = payload.as_object_mut() {
            let truncated_len =
                if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
                    let keep = end_msg_idx.min(msgs.len());
                    msgs.truncate(keep);
                    keep
                } else {
                    0
                };
            if let Some(tm) = obj.get_mut("turn_marks").and_then(Value::as_array_mut) {
                tm.truncate(mark_idx + 1);
            }
            let meta = json!({
                "target": target,
                "event_id": matched_event_id,
                "turn": mark_idx + 1,
                "message_count": truncated_len,
            });
            obj.insert("forked_at".into(), meta.clone());
            forked_at_meta = Some(meta);
        }
    }
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("forked_from".into(), json!(src_sid));
        obj.insert("forked_from_addr".into(), json!(src_addr));
        obj.insert("forked_ms".into(), json!(now_ms()));
        obj.remove("usage");
    }

    let new_sid = next_id("api");
    create_private_dirs(&layout.sessions_dir())?;
    write_json_atomic(&layout.session_path(&new_sid), &payload)?;
    let dst_prev = store.load(&dst_addr)?;
    let expected_rev = dst_prev.as_ref().map_or(0, |r| r.revision);
    let next_rev = expected_rev.saturating_add(1);
    let mut dst_cfg = src_rec.config.unwrap_or_default();
    dst_cfg.parent_addr = Some(src_addr.clone());
    let saved = store.save_if_revision(
        &ThreadRecord {
            addr: dst_addr.clone(),
            session_id: Some(new_sid.clone()),
            last_model: src_rec.last_model,
            updated_ms: now_ms(),
            usage: None,
            revision: next_rev,
            engine: src_rec.engine,
            prompt_hash: src_rec.prompt_hash,
            fallback_catchup: src_rec.fallback_catchup,
            config: dst_cfg.into_option(),
        },
        expected_rev,
    )?;
    if !saved {
        return Err(Error::msg(format!(
            "destination thread {dst_addr} changed concurrently during fork; retry"
        )));
    }
    let mut out = json!({
        "forked": true,
        "src_addr": src_addr,
        "dst_addr": dst_addr,
        "parent_addr": src_addr,
        "src_session_id": src_sid,
        "session_id": new_sid,
    });
    if let Some(meta) = forked_at_meta {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("forked_at".into(), meta);
        }
    }
    Ok(out)
}

fn session_detail_value(layout: &Layout, args: &[String]) -> Result<Value> {
    let mut target: Option<String> = None;
    let mut tail: usize = 20;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tail" => {
                let val = next_flag_value(args, &mut i, "--tail")?;
                tail = val
                    .parse::<usize>()
                    .map_err(|_| Error::invalid_input("--tail must be a positive integer"))?
                    .clamp(1, 200);
            }
            other if other.starts_with('-') => {
                return Err(Error::invalid_input(format!(
                    "unknown session option: {other}\nusage: cook ctl session <addr|session_id> [--tail N]"
                )));
            }
            other => {
                if target.is_none() {
                    target = Some(other.to_string());
                } else {
                    return Err(Error::invalid_input(
                        "usage: cook ctl session <addr|session_id> [--tail N]",
                    ));
                }
                i += 1;
            }
        }
    }
    let Some(query) = target else {
        return Err(Error::invalid_input(
            "usage: cook ctl session <addr|session_id> [--tail N] | config <addr> [...] | reset <addr> | compact <addr> <summary> | fork <src> <dst> [--at <event_id|turn>]",
        ));
    };

    let thread_store = ThreadStore::new(layout.threads_dir());
    // Direct O(1) lookup when `query` is an address before falling back to scanning all threads by session_id.
    let matched_thread = if let Ok(addr) = Address::try_new(&query) {
        thread_store.load(&addr).ok().flatten()
    } else {
        None
    }
    .or_else(|| {
        thread_store.list().ok().and_then(|all| {
            all.into_iter()
                .find(|t| t.session_id.as_deref() == Some(query.as_str()))
        })
    });

    let ready_pid = live_ready_snapshot(layout).map(|(p, _)| p);
    let active_turns = read_active_turns(layout, ready_pid);

    let resolved_addr = matched_thread
        .as_ref()
        .map(|t| t.addr.to_string())
        .or_else(|| {
            active_turns
                .iter()
                .find(|a| a.get("addr").and_then(Value::as_str) == Some(query.as_str()))
                .and_then(|a| a.get("addr").and_then(Value::as_str).map(str::to_string))
        })
        .or_else(|| Address::try_new(&query).ok().map(|a| a.to_string()));

    let resolved_sid = matched_thread
        .as_ref()
        .and_then(|t| t.session_id.clone())
        .or_else(|| {
            let candidate = layout.session_path(&query);
            candidate.is_file().then(|| query.clone())
        });

    let active = resolved_addr.as_deref().and_then(|addr| {
        active_turns
            .into_iter()
            .find(|a| a.get("addr").and_then(Value::as_str) == Some(addr))
    });

    let session_json: Option<(usize, Value)> = resolved_sid
        .as_deref()
        .and_then(|sid| fs::read_to_string(layout.session_path(sid)).ok())
        .and_then(|raw| {
            let len = raw.len();
            serde_json::from_str::<Value>(&raw).ok().map(|v| (len, v))
        });
    let history_chars = session_json.as_ref().map(|(len, _)| *len);
    let usage = session_json
        .as_ref()
        .and_then(|(_, v)| v.get("usage").filter(|u| !u.is_null()).cloned())
        .or_else(|| matched_thread.as_ref().and_then(|t| t.usage.clone()));
    let (transcript_total, transcript) = session_json
        .as_ref()
        .and_then(|(_, v)| v.get("messages").and_then(Value::as_array))
        .map(|msgs| {
            let total = msgs.len();
            let start = total.saturating_sub(tail);
            (total, msgs[start..].to_vec())
        })
        .unwrap_or((0, Vec::new()));

    let recent_events = resolved_addr
        .as_deref()
        .map(|addr| read_recent_events_for_addr(layout, addr, tail))
        .unwrap_or_default();

    if matched_thread.is_none()
        && active.is_none()
        && transcript.is_empty()
        && recent_events.is_empty()
    {
        return Err(Error::msg(format!("session not found: {query:?}")));
    }

    let turn_marks = session_json
        .as_ref()
        .and_then(|(_, v)| v.get("turn_marks").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();

    Ok(json!({
        "addr": resolved_addr,
        "session_id": resolved_sid,
        "engine": matched_thread.as_ref().and_then(|t| t.engine.clone()),
        "last_model": matched_thread.as_ref().and_then(|t| t.last_model.clone()),
        "config": matched_thread.as_ref().and_then(|t| t.config.clone()),
        "updated_ms": matched_thread.as_ref().map(|t| t.updated_ms),
        "history_chars": history_chars,
        "usage": usage,
        "active": active,
        "turn_marks": turn_marks,
        "transcript_total": transcript_total,
        "transcript": transcript,
        "recent_events": recent_events,
    }))
}

/// Read the last `tail` JSONL records matching `addr` by scanning fixed 64 KiB chunks backward
/// from EOF (zero overlapping re-reads, O(chunk) RAM regardless of `events.jsonl` size).
fn read_recent_events_for_addr(layout: &Layout, addr: &str, tail: usize) -> Vec<Value> {
    if tail == 0 {
        return Vec::new();
    }
    let Ok(mut file) = fs::File::open(layout.event_log_path()) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let mut pos = meta.len();
    if pos == 0 {
        return Vec::new();
    }
    let needle = serde_json::to_string(addr).unwrap_or_else(|_| format!("\"{addr}\""));
    let mut found: VecDeque<Value> = VecDeque::with_capacity(tail);
    let mut carry: Vec<u8> = Vec::new();

    while pos > 0 && found.len() < tail {
        let to_read = usize::try_from(pos.min(TAIL_SCAN_CHUNK_BYTES as u64)).unwrap_or(0);
        pos -= to_read as u64;
        if file.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chunk = vec![0u8; to_read];
        if file.read_exact(&mut chunk).is_err() {
            break;
        }
        if !carry.is_empty() {
            chunk.extend_from_slice(&carry);
            carry.clear();
        }
        let mut slice: &[u8] = &chunk;
        if pos > 0 {
            if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                carry.extend_from_slice(&slice[..nl]);
                slice = &slice[nl + 1..];
            } else {
                carry = chunk;
                continue;
            }
        }
        for raw_line in slice.rsplit(|&b| b == b'\n') {
            if raw_line.is_empty() {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            if !line.contains(&needle) {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(line) {
                if val.get("addr").and_then(Value::as_str) == Some(addr) {
                    found.push_front(val);
                    if found.len() >= tail {
                        break;
                    }
                }
            }
        }
    }
    if found.len() < tail && !carry.is_empty() {
        if let Ok(line) = std::str::from_utf8(&carry) {
            if line.contains(&needle) {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    if val.get("addr").and_then(Value::as_str) == Some(addr) {
                        found.push_front(val);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

fn latest_thread_model(layout: &Layout) -> Option<String> {
    let entries = fs::read_dir(layout.threads_dir()).ok()?;
    let mut best: Option<(u64, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(model) = val.get("last_model").and_then(Value::as_str) else {
            continue;
        };
        let updated = val.get("updated_ms").and_then(Value::as_u64).unwrap_or(0);
        if best.as_ref().is_none_or(|(ts, _)| updated > *ts) {
            best = Some((updated, model.to_string()));
        }
    }
    best.map(|(_, m)| m)
}

fn summarize_workers(layout: &Layout) -> Value {
    const WORKER_SPAWN_GRACE_MS: u64 = 5_000;
    let dir = layout.root().join("state").join("workers");
    let Ok(entries) = fs::read_dir(&dir) else {
        return json!({ "running": 0, "blocked": 0, "exited": 0, "total": 0 });
    };
    let now = now_ms();
    let (mut running, mut blocked, mut exited, mut total) = (0usize, 0usize, 0usize, 0usize);
    for entry in entries.flatten() {
        let wdir = entry.path();
        let meta = wdir.join("meta.json");
        let Ok(raw) = fs::read_to_string(&meta) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        total += 1;
        let raw_status = val.get("status").and_then(Value::as_str).unwrap_or("");
        if wdir.join("killed").exists() || matches!(raw_status, "killed" | "completed" | "failed") {
            continue;
        }
        if matches!(raw_status, "running" | "blocked" | "idle" | "starting") {
            let pid = val
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|p| u32::try_from(p).ok())
                .filter(|&p| p > 0)
                .or_else(|| {
                    fs::read_to_string(wdir.join("spawn.json"))
                        .ok()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| v.get("pid").and_then(Value::as_u64))
                        .and_then(|p| u32::try_from(p).ok())
                        .filter(|&p| p > 0)
                });
            let alive = match pid {
                Some(p) => is_pid_alive(p),
                None => val
                    .get("started_ms")
                    .and_then(Value::as_u64)
                    .is_some_and(|s| now.saturating_sub(s) < WORKER_SPAWN_GRACE_MS),
            };
            if !alive {
                exited += 1;
            } else if raw_status == "blocked" {
                blocked += 1;
            } else {
                running += 1;
            }
        }
    }
    json!({ "running": running, "blocked": blocked, "exited": exited, "total": total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{EventKind, LogDirection, NewMemoryEntry};

    #[test]
    fn read_recent_events_backward_chunk_scan_returns_exact_chronological_tail() {
        let dir = std::env::temp_dir().join(format!("cook-introspect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let layout = Layout::new(dir.clone());
        layout.ensure_dirs().expect("dirs");
        let log = EventLog::open(layout.event_log_path());
        let a1 = Address::try_new("cli:a1").expect("a1");
        let a2 = Address::try_new("cli:a2").expect("a2");
        let filler = "z".repeat(4_000);
        for i in 0..40u64 {
            let target = if i % 4 == 0 { &a1 } else { &a2 };
            log.append(NewMemoryEntry {
                addr: target,
                direction: LogDirection::In,
                kind: EventKind::Message,
                sender: "u",
                trust: None,
                event_id: None,
                session_id: None,
                model: None,
                op: None,
                text: &format!("msg-{i}-{filler}"),
                ts_ms: 1_000 + i,
            })
            .expect("append");
        }
        let tail = read_recent_events_for_addr(&layout, "cli:a1", 3);
        assert_eq!(tail.len(), 3);
        let texts: Vec<&str> = tail
            .iter()
            .filter_map(|v| v.get("text").and_then(Value::as_str))
            .collect();
        assert!(texts[0].starts_with("msg-28-"));
        assert!(texts[1].starts_with("msg-32-"));
        assert!(texts[2].starts_with("msg-36-"));
        let _ = fs::remove_dir_all(&dir);
    }
}
