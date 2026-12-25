//! Per-thread cumulative token, cache, and cost telemetry aggregation.

use serde_json::{json, Value};

/// Native requests are counted independently of the token accounting convention.
/// Keep known totals across partially metered turns without upgrading their coverage.
fn merge_requests(out: &mut Value, prev: Option<&Value>, turn: &Value) {
    let mut rows = prev.into_iter().chain(std::iter::once(turn));
    let mut metered = false;
    for key in ["api_calls", "usage_steps", "http_attempts", "http_retries"] {
        if let Some(count) = rows
            .clone()
            .filter_map(|row| row.get(key)?.as_u64())
            .reduce(u64::saturating_add)
        {
            out[key] = json!(count);
            metered = true;
        }
    }
    if !metered && !rows.clone().any(|row| row.get("usage_complete").is_some()) {
        return;
    }

    let mut causes = json!({});
    for row in rows.clone() {
        if let Some(counts) = row.get("http_retries_by_cause").and_then(Value::as_object) {
            for (cause, count) in counts {
                if let Some(n) = count.as_u64() {
                    let old = causes[cause].as_u64().unwrap_or(0);
                    causes[cause] = json!(old.saturating_add(n));
                }
            }
        }
    }
    out["http_retries_by_cause"] = causes;
    let complete = rows.all(|row| {
        let steps = row["api_calls"].as_u64();
        row["usage_complete"].as_bool() == Some(true)
            && steps.is_some()
            && steps == row["usage_steps"].as_u64()
            && steps == row["http_attempts"].as_u64()
            && row["http_retries"].as_u64() == Some(0)
            && row.get("http_retries_by_cause").is_none_or(|v| {
                v.as_object()
                    .is_some_and(|m| m.values().all(|n| n.as_u64() == Some(0)))
            })
            && row["input_tokens"].is_u64()
            && row["output_tokens"].is_u64()
    });
    out["usage_complete"] = json!(complete);
}

/// Merge one per-turn `usage` JSON object into cumulative thread telemetry.
pub(super) fn merge_thread_usage(
    prev: Option<&Value>,
    turn_usage: &Value,
    duration_ms: u64,
) -> Value {
    let get_u64 = |val: Option<&Value>, key: &str| -> u64 {
        val.and_then(|v| v.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let get_finite_f64 = |val: Option<&Value>, key: &str| -> Option<f64> {
        val.and_then(|v| v.get(key))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
    };
    let prev_acc = prev
        .and_then(|p| p.get("accounting"))
        .and_then(Value::as_str);
    let turn_acc = turn_usage.get("accounting").and_then(Value::as_str);
    // Re-express historical input in the latest provider's units. Switching
    // providers must preserve the total prompt, output and cache history.
    let prior_input = get_u64(prev, "input_tokens");
    let prior_cached =
        get_u64(prev, "cache_read_tokens").saturating_add(get_u64(prev, "cache_write_tokens"));
    let prior_input = match (prev_acc, turn_acc) {
        (Some("inclusive"), Some("exclusive")) => prior_input.saturating_sub(prior_cached),
        (Some("exclusive"), Some("inclusive")) => prior_input.saturating_add(prior_cached),
        _ => prior_input,
    };

    let turns = get_u64(prev, "turns").saturating_add(1);
    let last_in = get_u64(Some(turn_usage), "input_tokens");
    let last_out = get_u64(Some(turn_usage), "output_tokens");
    let last_cr = get_u64(Some(turn_usage), "cache_read_tokens");
    let last_cw = get_u64(Some(turn_usage), "cache_write_tokens");
    let total_in = prior_input.saturating_add(last_in);
    let total_out = get_u64(prev, "output_tokens").saturating_add(last_out);
    let total_cr = get_u64(prev, "cache_read_tokens").saturating_add(last_cr);
    let total_cw = get_u64(prev, "cache_write_tokens").saturating_add(last_cw);
    let accounting = turn_acc.or(prev_acc);
    let denom = match accounting {
        Some("inclusive") => total_in,
        _ => total_in.saturating_add(total_cr).saturating_add(total_cw),
    };
    let cache_hit_pct = (denom > 0)
        .then(|| (((total_cr as f64 / denom as f64) * 100.0).min(100.0) * 10.0).round() / 10.0);
    let last_ctx = get_u64(Some(turn_usage), "last_context_tokens");
    let last_cost = get_finite_f64(Some(turn_usage), "cost_usd");
    let prev_cost = get_finite_f64(prev, "cost_usd");
    let total_cost = match (prev_cost, last_cost) {
        (Some(a), Some(b)) => Some(((a + b) * 1_000_000.0).round() / 1_000_000.0),
        (None, Some(b)) => Some((b * 1_000_000.0).round() / 1_000_000.0),
        (Some(a), None) => Some(a),
        (None, None) => None,
    };
    let mut out = json!({"turns": turns, "last_duration_ms": duration_ms});
    merge_requests(&mut out, prev, turn_usage);
    // Native counter-only turns report no token totals. Keep any prior known
    // totals intact, without recording a fictional zero-token last turn.
    let has_tokens = turn_usage.get("http_attempts").is_none()
        || (turn_usage["input_tokens"].is_u64() && turn_usage["output_tokens"].is_u64());
    if has_tokens || prev.is_some_and(|row| row["input_tokens"].is_u64()) {
        out["input_tokens"] = json!(total_in);
        out["output_tokens"] = json!(total_out);
        out["cache_read_tokens"] = json!(total_cr);
        out["cache_write_tokens"] = json!(total_cw);
    }
    if has_tokens {
        out["last_input_tokens"] = json!(last_in);
        out["last_output_tokens"] = json!(last_out);
        out["last_cache_read_tokens"] = json!(last_cr);
    }
    if let Some(obj) = out.as_object_mut() {
        if let Some(acc) = accounting {
            obj.insert("accounting".into(), json!(acc));
        }
        if last_ctx > 0 {
            obj.insert("last_context_tokens".into(), json!(last_ctx));
        }
        if let Some(pct) = cache_hit_pct {
            obj.insert("cache_hit_pct".into(), json!(pct));
        }
        if let Some(c) = total_cost {
            obj.insert("cost_usd".into(), json!(c));
        }
        if let Some(lc) = last_cost {
            obj.insert("last_cost_usd".into(), json!(lc));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observed() -> Value {
        json!({
            "api_calls": 1, "usage_steps": 1, "http_attempts": 1, "http_retries": 0,
            "http_retries_by_cause": {}, "usage_complete": true, "accounting": "inclusive",
            "input_tokens": 100, "output_tokens": 15, "cache_read_tokens": 50, "cache_write_tokens": 10
        })
    }

    #[test]
    fn retries_and_incomplete_coverage_survive_later_observed_turns() {
        let mut retried = observed();
        retried["http_attempts"] = json!(3);
        retried["http_retries"] = json!(2);
        retried["http_retries_by_cause"] = json!({"stream": 1, "rate_limit": 1});
        retried["usage_complete"] = json!(false);
        let one = merge_thread_usage(None, &retried, 2);
        let two = merge_thread_usage(Some(&one), &retried, 3);
        let total = merge_thread_usage(Some(&two), &observed(), 4);
        assert_eq!(total["api_calls"], 3);
        assert_eq!(total["usage_steps"], 3);
        assert_eq!(total["http_attempts"], 7);
        assert_eq!(total["http_retries"], 4);
        assert_eq!(
            total["http_retries_by_cause"],
            json!({"stream": 2, "rate_limit": 2})
        );
        assert_eq!(total["usage_complete"], false);
        assert_eq!(total["input_tokens"], 300);
    }

    #[test]
    fn missing_usage_is_unknown_and_legacy_totals_keep_their_coverage_gap() {
        let missing = json!({
            "api_calls": 0, "usage_steps": 0, "http_attempts": 1,
            "http_retries": 0, "usage_complete": false
        });
        let first = merge_thread_usage(None, &missing, 1);
        assert!(first.get("input_tokens").is_none());
        assert_eq!(first["http_attempts"], 1);
        let legacy = json!({"turns": 1, "input_tokens": 20, "output_tokens": 3});
        let second = merge_thread_usage(Some(&legacy), &observed(), 2);
        assert_eq!(second["usage_complete"], false);
        let third = merge_thread_usage(Some(&second), &missing, 3);
        assert_eq!(third["input_tokens"], 120);
        assert!(third.get("last_input_tokens").is_none());
        assert_eq!(third["http_attempts"], 2);
        assert_eq!(third["http_retries"], 0);
    }

    #[test]
    fn provider_accounting_changes_preserve_prompt_and_step_totals() {
        let first = merge_thread_usage(None, &observed(), 1);
        let mut exclusive = observed();
        exclusive["accounting"] = json!("exclusive");
        exclusive["input_tokens"] = json!(40);
        let second = merge_thread_usage(Some(&first), &exclusive, 2);
        assert_eq!(second["input_tokens"], 80);
        assert_eq!(second["cache_hit_pct"], 50.0);
        let third = merge_thread_usage(Some(&second), &observed(), 3);
        assert_eq!(third["input_tokens"], 300);
        assert_eq!(third["output_tokens"], 45);
        assert_eq!(third["cache_read_tokens"], 150);
        assert_eq!(third["cache_write_tokens"], 30);
        assert_eq!(third["http_attempts"], 3);
        assert_eq!(third["usage_complete"], true);
    }
}
