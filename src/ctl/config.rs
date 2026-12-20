//! Per-thread configuration control plane (`cook ctl session config`) and thread-aware status overlay.

use super::next_flag_value;
use crate::api_engine::ApiProtocol;
use crate::error::{Error, Result};
use crate::store::{
    discover_plugins, sanitize_endpoint_url, Address, Layout, PluginKind, ThreadConfig, ThreadStore,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::str::FromStr;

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

fn is_clear_keyword(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "inherit" | "default" | "clear"
    )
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

fn parse_opt_engine(layout: &Layout, raw: &str, flag: &str) -> Result<Option<String>> {
    if is_clear_keyword(raw) {
        return Ok(None);
    }
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return Err(Error::invalid_input(format!("{flag} must be non-empty")));
    }
    if ApiProtocol::from_engine_name(&clean).is_some() || clean == "command" {
        return Ok(Some(clean));
    }
    if discover_plugins(layout, PluginKind::Engine)
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&clean) && p.entrypoint("run").is_some())
    {
        return Ok(Some(clean));
    }
    let available = available_engine_names(layout).join(", ");
    Err(Error::invalid_input(format!(
        "unknown engine {clean:?} for {flag}; available engines: {available}"
    )))
}

fn parse_opt_bool(raw: &str, flag: &str) -> Result<Option<bool>> {
    if is_clear_keyword(raw) {
        return Ok(None);
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" => Ok(Some(false)),
        _ => Err(Error::invalid_input(format!(
            "{flag} expects true|false|inherit, got {raw:?}"
        ))),
    }
}

fn parse_opt_min_int<T>(raw: &str, flag: &str, min: T) -> Result<Option<T>>
where
    T: FromStr + PartialOrd + std::fmt::Display + Copy,
{
    if is_clear_keyword(raw) {
        return Ok(None);
    }
    raw.trim()
        .parse::<T>()
        .ok()
        .filter(|&v| v >= min)
        .map(Some)
        .ok_or_else(|| {
            if min.to_string() == "1" {
                Error::invalid_input(format!("{flag} must be a positive integer"))
            } else {
                Error::invalid_input(format!("{flag} must be an integer >= {min}"))
            }
        })
}

fn parse_opt_http_url(raw: &str, flag: &str) -> Result<Option<String>> {
    if is_clear_keyword(raw) {
        return Ok(None);
    }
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
    Ok(Some(trimmed.to_string()))
}

fn apply_config_args(layout: &Layout, args: &[String], cfg: &mut ThreadConfig) -> Result<()> {
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--reset" => {
                *cfg = ThreadConfig::default();
                i += 1;
            }
            "--engine" => {
                cfg.engine = parse_opt_engine(layout, next_flag_value(args, &mut i, flag)?, flag)?
            }
            "--model" => cfg.model = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?,
            "--effort" => cfg.effort = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?,
            "--service-tier" => {
                cfg.service_tier = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?
            }
            "--api-url" => {
                cfg.api_url = parse_opt_http_url(next_flag_value(args, &mut i, flag)?, flag)?
            }
            "--api-key-env" => {
                let raw = next_flag_value(args, &mut i, flag)?;
                cfg.api_key_env = if is_clear_keyword(raw) {
                    None
                } else {
                    ThreadConfig::validate_api_key_env(raw)?;
                    Some(raw.trim().to_string())
                };
            }
            "--fallback-engine" => {
                cfg.fallback_engine =
                    parse_opt_engine(layout, next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--fallback-model" => {
                cfg.fallback_model = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--fallback-effort" => {
                cfg.fallback_effort = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--workdir" => {
                cfg.workdir =
                    parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?.map(PathBuf::from);
            }
            "--subagent-engine" => {
                cfg.subagent_engine =
                    parse_opt_engine(layout, next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--subagent-model" => {
                cfg.subagent_model = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--subagent-effort" => {
                cfg.subagent_effort = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--max-tool-steps" => {
                cfg.max_tool_steps =
                    parse_opt_min_int::<usize>(next_flag_value(args, &mut i, flag)?, flag, 1)?;
            }
            "--turn-timeout-secs" => {
                cfg.turn_timeout_secs =
                    parse_opt_min_int::<u64>(next_flag_value(args, &mut i, flag)?, flag, 1)?;
            }
            "--max-tokens" => {
                cfg.max_tokens =
                    parse_opt_min_int::<u32>(next_flag_value(args, &mut i, flag)?, flag, 1)?;
            }
            "--max-history-chars" => {
                cfg.max_history_chars =
                    parse_opt_min_int::<usize>(next_flag_value(args, &mut i, flag)?, flag, 12_000)?;
            }
            "--system-append" => {
                cfg.system_append = parse_opt_text(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--ephemeral" => {
                cfg.ephemeral = parse_opt_bool(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--include-memory-md" => {
                cfg.include_memory_md = parse_opt_bool(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "--parent-addr" => {
                let raw = next_flag_value(args, &mut i, flag)?;
                cfg.parent_addr = if is_clear_keyword(raw) {
                    None
                } else {
                    Some(Address::try_new(raw)?)
                };
            }
            "--stream" => {
                cfg.stream = parse_opt_bool(next_flag_value(args, &mut i, flag)?, flag)?;
            }
            "-h" | "--help" => return Err(Error::invalid_input(SESSION_CONFIG_USAGE)),
            other => {
                return Err(Error::invalid_input(format!(
                    "unknown session config option: {other}\n\n{SESSION_CONFIG_USAGE}"
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn session_config_value(layout: &Layout, args: &[String]) -> Result<Value> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        return Err(Error::invalid_input(SESSION_CONFIG_USAGE));
    }
    let addr = Address::try_new(&args[0])?;
    let flag_args = &args[1..];

    let store = ThreadStore::new(layout.threads_dir());
    let (updated, rec) = if flag_args.is_empty() {
        (false, store.load(&addr)?)
    } else {
        // Validate args before acquiring the cross-process lock or creating a thread file.
        let mut dry_run = ThreadConfig::default();
        apply_config_args(layout, flag_args, &mut dry_run)?;
        let saved = store.update_config(&addr, |cfg| apply_config_args(layout, flag_args, cfg))?;
        (true, Some(saved))
    };

    let mut warnings: Vec<String> = Vec::new();
    if let Some(cfg) = rec.as_ref().and_then(|r| r.config.as_deref()) {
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
        "config": rec.as_ref().and_then(|r| r.config.as_deref()),
        "engine": rec.as_ref().and_then(|r| r.engine.as_deref()),
        "last_model": rec.as_ref().and_then(|r| r.last_model.as_deref()),
        "available_engines": available_engine_names(layout),
    });
    if !warnings.is_empty() {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("warnings".into(), json!(warnings));
        }
    }
    Ok(out)
}

/// Overlay active per-thread overrides onto `cook ctl status`'s `runtime`, `workdir`, and `subagents`.
pub(super) fn apply_thread_config_to_status_runtime(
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
