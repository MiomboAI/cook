//! Durable session persistence, bounded LRU cache, crash repair, and context budgeting.
//!
//! Owns every read/write to `state/sessions/<id>.json`:
//! - Synchronous compact atomic checkpoints per step so errors or crashes never discard work
//! - Count- and byte-bounded LRU in-memory cache (`MAX_CACHED_SESSIONS`, `MAX_CACHED_BYTES`)
//!   with zero-clone `peek` for metadata checks
//! - Unreadable and corrupt sessions fail closed and remain intact for recovery
//! - Automatic unpaired tool-call repair on load preserving strict Anthropic role alternation
//! - Layered 70% low-water-mark context budgeting (compact large older tool outputs -> drop
//!   prior turns -> drop oldest step groups keeping root prompt pinned) with `.archive.jsonl` archival
//! - Periodic TTL cleanup for orphaned `cmd-*.out` tool spool files
//! - Exact provider-aware token/cache telemetry ([`TokenAccounting::Inclusive`] vs
//!   [`TokenAccounting::Exclusive`])

use crate::api_engine::wire::{StepUsage, TokenAccounting};
use crate::api_engine::ApiProtocol;
use crate::error::Error;
use crate::store::{
    create_private_dirs, now_ms, write_json_compact_atomic, write_json_compact_atomic_ephemeral,
    Address,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Maximum resident sessions retained in RAM (least-recently-used entries evict cleanly to disk).
const MAX_CACHED_SESSIONS: usize = 64;
/// Maximum total estimated bytes retained across cached sessions in RAM (16 MiB).
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;
/// Low-water-mark ratio applied when trimming saturated sessions so prompt caching stays warm
/// across subsequent turns instead of shifting the prefix on every single turn.
const TRIM_LOW_WATER_NUM: usize = 7;
const TRIM_LOW_WATER_DEN: usize = 10;
/// Tool outputs strictly larger than this threshold in older steps are compacted in-place before
/// dropping entire assistant+tool step groups.
const COMPACT_TOOL_OUTPUT_THRESHOLD_CHARS: usize = 2_000;
const COMPACT_TOOL_HEAD_CHARS: usize = 350;
const COMPACT_TOOL_TAIL_CHARS: usize = 250;
/// Number of most-recent assistant step groups kept uncompacted during intra-turn compaction.
const KEEP_RECENT_UNCOMPACTED_STEPS: usize = 3;
/// Minimum interval between `cmd-*.out` spool pruning passes (10 minutes).
const SPOOL_PRUNE_INTERVAL_MS: u64 = 10 * 60 * 1_000;
/// Age threshold after which orphaned `cmd-*.out` tool output spools are purged (24 hours).
const SPOOL_TTL: Duration = Duration::from_secs(24 * 60 * 60);

const NO_RESULT_STUB: &str =
    "[harness] this tool call has no result because the previous run stopped before it returned";

/// Shared turn and session counters. Legacy `api_calls` counts returned model steps.
/// A request may fail without returning a step, or be retried before returning one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct RequestUsage {
    api_calls: u64,
    #[serde(default)]
    http_attempts: u64,
    #[serde(default)]
    http_retries: u64,
    #[serde(default)]
    http_retries_by_cause: BTreeMap<String, u64>,
    #[serde(default)]
    usage_steps: u64,
    #[serde(default)]
    usage_complete: bool,
}

impl RequestUsage {
    pub(super) fn record_attempt(&mut self, retry: Option<&'static str>) {
        self.http_attempts = self.http_attempts.saturating_add(1);
        // Leave this false if the send is interrupted or the provider omits usage.
        self.usage_complete = false;
        if let Some(cause) = retry {
            self.http_retries = self.http_retries.saturating_add(1);
            let count = self
                .http_retries_by_cause
                .entry(cause.to_owned())
                .or_default();
            *count = count.saturating_add(1);
        }
    }

    fn record_step(&mut self, observed: bool) {
        self.api_calls = self.api_calls.saturating_add(1);
        if observed {
            self.usage_steps = self.usage_steps.saturating_add(1);
        }
        // Do not infer zero cost for rejected, failed or interrupted requests.
        // Pre-metering sessions have no usage_steps for their historical api_calls.
        self.usage_complete = self.http_retries == 0
            && self.usage_steps == self.api_calls
            && self.api_calls == self.http_attempts;
    }
}

/// Cumulative and latest-turn token & prompt-cache telemetry persisted per session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct SessionUsage {
    #[serde(default)]
    pub(super) accounting: TokenAccounting,
    pub(super) turns: u64,
    #[serde(flatten)]
    pub(super) requests: RequestUsage,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) cache_read_tokens: u64,
    pub(super) cache_write_tokens: u64,
    #[serde(default)]
    pub(super) reasoning_tokens: u64,
    pub(super) last_input_tokens: u64,
    pub(super) last_output_tokens: u64,
    pub(super) last_cache_read_tokens: u64,
    /// Prompt token count of the latest single API call (actual context window occupancy).
    #[serde(default)]
    pub(super) last_context_tokens: u64,
    pub(super) last_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cache_hit_pct: Option<f64>,
}

impl SessionUsage {
    pub(super) fn record_step(&mut self, step: StepUsage) {
        self.requests.record_step(step.observed);
        if !step.observed {
            return;
        }
        self.accounting = step.accounting;
        self.input_tokens = self.input_tokens.saturating_add(step.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(step.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(step.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(step.cache_write_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(step.reasoning_tokens);
        self.last_context_tokens = step.context_tokens();
        self.recompute_cache_hit_pct();
    }

    pub(super) fn finish_turn(&mut self, turn: &TurnStepStats, duration_ms: u64) {
        self.turns += 1;
        self.last_input_tokens = turn.input_tokens;
        self.last_output_tokens = turn.output_tokens;
        self.last_cache_read_tokens = turn.cache_read_tokens;
        if turn.last_context_tokens > 0 {
            self.last_context_tokens = turn.last_context_tokens;
        }
        self.last_duration_ms = duration_ms;
        self.recompute_cache_hit_pct();
    }

    pub(super) fn recompute_cache_hit_pct(&mut self) {
        let denom = match self.accounting {
            TokenAccounting::Inclusive => self.input_tokens,
            TokenAccounting::Exclusive => self
                .input_tokens
                .saturating_add(self.cache_read_tokens)
                .saturating_add(self.cache_write_tokens),
        };
        self.cache_hit_pct = if denom > 0 {
            let pct = (self.cache_read_tokens as f64 / denom as f64) * 100.0;
            Some((pct.clamp(0.0, 100.0) * 10.0).round() / 10.0)
        } else {
            None
        };
    }
}

/// Token & step accumulator for one user turn.
#[derive(Debug, Default, Clone)]
pub(super) struct TurnStepStats {
    pub(super) accounting: TokenAccounting,
    pub(super) requests: RequestUsage,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) cache_read_tokens: u64,
    pub(super) cache_write_tokens: u64,
    pub(super) reasoning_tokens: u64,
    pub(super) last_context_tokens: u64,
}

impl TurnStepStats {
    pub(super) fn add_step(&mut self, u: StepUsage) {
        self.requests.record_step(u.observed);
        if !u.observed {
            return;
        }
        self.accounting = u.accounting;
        self.input_tokens = self.input_tokens.saturating_add(u.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(u.output_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(u.cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(u.cache_write_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(u.reasoning_tokens);
        self.last_context_tokens = u.context_tokens();
    }

    /// Convert per-turn stats into the uniform `TurnResult.usage` JSON shape consumed by the kernel.
    #[must_use]
    pub(super) fn to_turn_usage_value(&self) -> Option<Value> {
        if self.requests.http_attempts == 0 {
            return None;
        }
        let mut usage = json!(self.requests);
        // Preserve request counts even when there are no observed token totals.
        if self.requests.usage_steps > 0 {
            usage["accounting"] = json!(self.accounting);
            usage["input_tokens"] = json!(self.input_tokens);
            usage["output_tokens"] = json!(self.output_tokens);
            usage["cache_read_tokens"] = json!(self.cache_read_tokens);
            usage["cache_write_tokens"] = json!(self.cache_write_tokens);
            usage["reasoning_tokens"] = json!(self.reasoning_tokens);
            usage["last_context_tokens"] = json!(self.last_context_tokens);
        }
        Some(usage)
    }
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Turn boundary bookmark stored in [`StoredSession`] so `cook ctl session fork --at <event_id|turn>`
/// can slice `messages` at an exact completed-turn prefix (preserving provider KV-cache prefix reuse).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct TurnMark {
    pub(super) event_id: String,
    pub(super) end_msg_idx: usize,
    // A subsequent Anthropic turn can append blocks to the same trailing user message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end_block_idx: Option<usize>,
    // Stable across front trims. Legacy sessions with an unknown offset remain ID-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ForkPoint {
    target: String,
    event_id: String,
    turn: Option<usize>,
    message_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end_block_idx: Option<usize>,
}

/// Persisted conversation state for one session ID (`state/sessions/<id>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredSession {
    pub(super) system: Option<String>,
    pub(super) messages: Vec<Value>,
    #[serde(default)]
    pub(super) usage: SessionUsage,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) trim_count: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) turn_marks: Vec<TurnMark>,
    // Retain the high-water mark even when all bookmarks have been evicted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_marked_turn: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) forked_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) forked_from_addr: Option<Address>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) forked_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) forked_at: Option<ForkPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compacted_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compacted_ms: Option<u64>,
}

impl Default for StoredSession {
    fn default() -> Self {
        Self {
            system: None,
            messages: Vec::new(),
            usage: SessionUsage::default(),
            trim_count: 0,
            turn_marks: Vec::new(),
            // New sessions can trim during their first turn. Missing on older files
            // means the original turn count must be established before numbering.
            last_marked_turn: Some(0),
            forked_from: None,
            forked_from_addr: None,
            forked_ms: None,
            forked_at: None,
            compacted_from: None,
            compacted_ms: None,
        }
    }
}

impl StoredSession {
    fn number_legacy_marks(&mut self) {
        if self.last_marked_turn.is_none() && self.trim_count == 0 {
            for (idx, mark) in self.turn_marks.iter_mut().enumerate() {
                mark.turn = Some(idx + 1);
            }
            self.last_marked_turn = Some(self.turn_marks.len());
        }
    }

    /// Record the first completed boundary for this event. A redelivery must never
    /// advance an earlier bookmark past unrelated turns.
    pub(super) fn record_turn_mark(&mut self, event_id: &str) {
        if self.turn_marks.iter().rev().any(|m| m.event_id == event_id) {
            return;
        }
        self.number_legacy_marks();
        self.last_marked_turn = self.last_marked_turn.and_then(|n| n.checked_add(1));
        let end_block_idx = self
            .messages
            .last()
            .filter(|msg| msg["role"] == "user")
            .and_then(|msg| msg["content"].as_array())
            .map(Vec::len);
        self.turn_marks.push(TurnMark {
            event_id: event_id.to_string(),
            end_msg_idx: self.messages.len(),
            end_block_idx,
            turn: self.last_marked_turn,
        });
    }

    /// Cut only at a known boundary. A stale index must never silently select a later turn.
    fn truncate_at(&mut self, target: &str) -> crate::error::Result<ForkPoint> {
        self.number_legacy_marks();
        let marks = &self.turn_marks;
        let selected = marks.iter().position(|m| m.event_id == target).or_else(|| {
            let n = target.parse::<usize>().ok()?;
            marks.iter().position(|m| m.turn == Some(n))
        });
        let Some(idx) = selected else {
            let ids = marks
                .iter()
                .map(|m| m.event_id.as_str())
                .collect::<Vec<_>>();
            return Err(Error::invalid_input(format!(
                "turn mark {target:?} unavailable (unknown or trimmed). Available event IDs: {}",
                ids.join(", ")
            )));
        };
        let mark = &marks[idx];
        let unavailable = || {
            Error::invalid_input(format!(
                "turn mark {target:?} unavailable: missing or invalid message/block boundary"
            ))
        };
        let last = mark
            .end_msg_idx
            .checked_sub(1)
            .and_then(|i| self.messages.get_mut(i))
            .ok_or_else(unavailable)?;
        if let Some(n) = mark.end_block_idx {
            if last["role"] != "user" {
                return Err(unavailable());
            }
            let blocks = last
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .filter(|blocks| n > 0 && n <= blocks.len())
                .ok_or_else(unavailable)?;
            blocks.truncate(n);
        } else if last["role"] == "user" && last["content"].is_array() {
            // A legacy user-array mark cannot distinguish pre- and post-cancellation blocks.
            return Err(unavailable());
        }
        let point = ForkPoint {
            target: target.to_string(),
            event_id: mark.event_id.clone(),
            turn: mark.turn,
            message_count: mark.end_msg_idx,
            end_block_idx: mark.end_block_idx,
        };
        self.messages.truncate(mark.end_msg_idx);
        self.last_marked_turn = mark.turn;
        self.turn_marks.truncate(idx + 1);
        Ok(point)
    }

    /// Set the immediate parent of this new session, replacing any inherited fork point.
    /// The child gets its own runtime prompt and usage. Shared files and memory stay live.
    pub(crate) fn prepare_fork(
        &mut self,
        src_sid: &str,
        src_addr: &Address,
        target: Option<&str>,
    ) -> crate::error::Result<Option<Value>> {
        self.forked_at = target.map(|t| self.truncate_at(t)).transpose()?;
        self.forked_from = Some(src_sid.to_string());
        self.forked_from_addr = Some(src_addr.clone());
        self.forked_ms = Some(now_ms());
        self.usage = SessionUsage::default();
        if target.is_some() {
            self.system = None;
        }
        Ok(self.forked_at.as_ref().map(|point| json!(point)))
    }

    /// Shift or drop older turn bookmarks after Stage 2 front drops, optional Stage 3 inner
    /// cuts, and any inserted trim notice at `insert_idx`.
    pub(super) fn adjust_turn_marks_after_trim(
        &mut self,
        front_dropped: usize,
        inner_cut_start: usize,
        inner_dropped: usize,
        insert_idx: usize,
        added: usize,
    ) {
        let max_len = self.messages.len();
        self.turn_marks.retain_mut(|mark| {
            if mark.end_msg_idx <= front_dropped {
                return false;
            }
            let mut shifted = mark.end_msg_idx.saturating_sub(front_dropped);
            if inner_dropped > 0 && shifted > inner_cut_start {
                if shifted <= inner_cut_start.saturating_add(inner_dropped) {
                    return false;
                }
                shifted = shifted.saturating_sub(inner_dropped);
            }
            if added > 0 && insert_idx < shifted {
                shifted = shifted.saturating_add(added);
            }
            mark.end_msg_idx = shifted;
            shifted > 0 && shifted <= max_len
        });
    }

    fn estimated_bytes(&self) -> usize {
        let sys_len = self.system.as_deref().map_or(0, str::len);
        let msg_len: usize = self.messages.iter().map(raw_value_byte_len).sum();
        sys_len.saturating_add(msg_len).saturating_add(256)
    }
}

/// Exact serialized-size proxy (including base64 image payloads) for RAM cache accounting.
fn raw_value_byte_len(val: &Value) -> usize {
    match val {
        Value::String(s) => s.len(),
        Value::Array(arr) => arr.iter().map(raw_value_byte_len).sum(),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| k.len() + raw_value_byte_len(v) + 4)
            .sum(),
        Value::Number(_) => 8,
        Value::Bool(_) | Value::Null => 4,
    }
}

/// Outcome of a low-water-mark trim/compaction pass.
#[derive(Debug, Clone)]
pub(super) struct TrimReport {
    pub(super) dropped_messages: usize,
    pub(super) compacted_outputs: usize,
    pub(super) saved_chars: usize,
    pub(super) archive_path: Option<PathBuf>,
}

/// A session can be atomically replaced by a different endpoint's engine between
/// turns. Bind cached history to the file generation, not just the logical ID.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Generation {
    device: u64,
    inode: u64,
    length: u64,
    changed: (i64, i64),
}

impl Generation {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        meta.is_file().then(|| Self {
            device: meta.dev(),
            inode: meta.ino(),
            length: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

struct CachedSession {
    generation: Generation,
    session: StoredSession,
    bytes: usize,
}

struct LruCache {
    map: HashMap<String, CachedSession>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl LruCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn peek(&self, key: &str, path: &Path) -> Option<&StoredSession> {
        let entry = self.map.get(key)?;
        (entry.generation == Generation::of(path)?).then_some(&entry.session)
    }

    fn get(&mut self, key: &str, path: &Path) -> Option<StoredSession> {
        let val = self.peek(key, path)?.clone();
        self.touch(key);
        Some(val)
    }

    fn put(&mut self, key: String, val: StoredSession, generation: Generation) {
        let bytes = val.estimated_bytes();
        if let Some(prev) = self.map.insert(
            key.clone(),
            CachedSession {
                generation,
                session: val,
                bytes,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.touch(&key);
        while self.map.len() > MAX_CACHED_SESSIONS
            || (self.map.len() > 1 && self.total_bytes > MAX_CACHED_BYTES)
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(evicted) = self.map.remove(&oldest) {
                    self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
                }
            } else {
                break;
            }
        }
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
    }

    fn remove(&mut self, key: &str) {
        if let Some(evicted) = self.map.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
        }
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
    }
}

/// Single authoritative store for native API engine session files (`state/sessions/`).
pub(super) struct SessionStore {
    sessions_dir: PathBuf,
    cache: Mutex<LruCache>,
    last_spool_prune_ms: AtomicU64,
}

impl SessionStore {
    pub(super) fn new(sessions_dir: PathBuf) -> Self {
        Self {
            sessions_dir,
            cache: Mutex::new(LruCache::new()),
            last_spool_prune_ms: AtomicU64::new(0),
        }
    }

    pub(super) fn session_path(&self, session_id: &str) -> PathBuf {
        self.sessions_dir.join(format!(
            "{}.json",
            crate::store::sanitize_session_id(session_id)
        ))
    }

    pub(super) fn archive_path(&self, session_id: &str) -> PathBuf {
        self.sessions_dir.join(format!(
            "{}.archive.jsonl",
            crate::store::sanitize_session_id(session_id)
        ))
    }

    /// Return `true` if `session_id` exists in cache or on disk with a non-empty `system` prompt.
    pub(super) fn has_system_prompt(&self, session_id: &str) -> bool {
        {
            let guard = self.cache.lock().expect("session cache lock poisoned");
            if let Some(found) = guard.peek(session_id, &self.session_path(session_id)) {
                return found
                    .system
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
            }
        }
        let path = self.session_path(session_id);
        crate::store::read_regular_file_nofollow(&path)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<StoredSession>(&s).ok())
            .and_then(|sess| sess.system)
            .is_some_and(|s| !s.trim().is_empty())
    }

    /// Only a genuinely missing session starts empty. A failed read must never
    /// cause the next checkpoint to replace the user's original history.
    pub(super) fn load(
        &self,
        session_id: &str,
        protocol: ApiProtocol,
    ) -> crate::error::Result<(StoredSession, usize)> {
        let path = self.session_path(session_id);
        let cached = self
            .cache
            .lock()
            .expect("session cache lock poisoned")
            .get(session_id, &path);
        let mut session = match cached {
            Some(session) => session,
            None => {
                match crate::store::read_regular_file_nofollow(&path).map_err(Error::session)? {
                    None => StoredSession::default(),
                    Some(raw) => serde_json::from_str(&raw).map_err(|err| {
                        Error::session(Error::json(format!("reading {}", path.display()), err))
                    })?,
                }
            }
        };
        let repaired = repair_unpaired_tool_calls(&mut session.messages, protocol);
        Ok((session, repaired))
    }

    /// Persist `session` synchronously and atomically in compact JSON to disk BEFORE updating the
    /// LRU cache so a failed checkpoint write never diverges RAM from disk.
    pub(super) fn save_checkpoint(
        &self,
        session_id: &str,
        session: &StoredSession,
    ) -> crate::error::Result<()> {
        self.save_checkpoint_inner(session_id, session, true)
    }

    /// Persist a mid-turn checkpoint atomically (`0600` temp + rename) without per-step `fsync`,
    /// eliminating redundant overlayfs `fsync` stalls while keeping durable `fsync` at turn end.
    pub(super) fn save_checkpoint_ephemeral(
        &self,
        session_id: &str,
        session: &StoredSession,
    ) -> crate::error::Result<()> {
        self.save_checkpoint_inner(session_id, session, false)
    }

    fn save_checkpoint_inner(
        &self,
        session_id: &str,
        session: &StoredSession,
        synced: bool,
    ) -> crate::error::Result<()> {
        let path = self.session_path(session_id);
        let res = if synced {
            write_json_compact_atomic(&path, session)
        } else {
            write_json_compact_atomic_ephemeral(&path, session)
        };
        // Mid-turn checkpoints are never used by this turn. Avoid cloning a large
        // transcript until the durable save, and invalidate on any failed write.
        let mut guard = self.cache.lock().expect("session cache lock poisoned");
        if let Some(generation) = (synced && res.is_ok())
            .then(|| Generation::of(&path))
            .flatten()
        {
            guard.put(session_id.to_string(), session.clone(), generation);
        } else {
            guard.remove(session_id);
        }
        res.map_err(Error::session)
    }

    /// Evict `session_id` from the in-memory LRU cache and remove its on-disk files.
    /// Used to clean up ephemeral stateless turns (e.g. heartbeat triage or 1-hop failover).
    pub(super) fn delete(&self, session_id: &str) {
        {
            let mut guard = self.cache.lock().expect("session cache lock poisoned");
            guard.remove(session_id);
        }
        let _ = fs::remove_file(self.session_path(session_id));
        let _ = fs::remove_file(self.archive_path(session_id));
    }

    /// Append dropped or compacted messages to `state/sessions/<id>.archive.jsonl` (private `0600`).
    pub(super) fn archive_messages(&self, session_id: &str, archived: &[Value]) -> Option<PathBuf> {
        if archived.is_empty() {
            return None;
        }
        if create_private_dirs(&self.sessions_dir).is_err() {
            return None;
        }
        let path = self.archive_path(session_id);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .ok()?;
        let ts = now_ms();
        for msg in archived {
            let line = serde_json::to_string(&json!({ "archived_ms": ts, "message": msg })).ok()?;
            writeln!(file, "{line}").ok()?;
        }
        file.sync_data().ok()?;
        Some(path)
    }

    /// Throttled background hygiene: purge orphaned `cmd-*.out` spool files older than 24h at most
    /// once every 10 minutes. Never touches `.json` sessions or `.archive.jsonl`.
    pub(super) fn prune_stale_spools(&self) {
        let now = now_ms();
        let last = self.last_spool_prune_ms.load(Ordering::Relaxed);
        if last > 0 && now.saturating_sub(last) < SPOOL_PRUNE_INTERVAL_MS {
            return;
        }
        if self
            .last_spool_prune_ms
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.sessions_dir) else {
            return;
        };
        let cutoff = SystemTime::now().checked_sub(SPOOL_TTL);
        let Some(cutoff) = cutoff else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("cmd-") || !name_str.ends_with(".out") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    if let Ok(modified) = meta.modified() {
                        if modified < cutoff {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
    }
}

/// Approximate character budget charged for one attached vision image (~1k tokens) so raw
/// base64 bytes do not trigger premature context trimming.
pub(super) const IMAGE_BUDGET_CHARS: usize = 4_000;

/// Zero-allocation character-weight estimate for one serialized message value.
pub(super) fn message_char_len(val: &Value) -> usize {
    match val {
        Value::String(s) => s.len(),
        Value::Array(arr) => arr.iter().map(message_char_len).sum(),
        Value::Object(map) => {
            if matches!(
                map.get("type").and_then(Value::as_str),
                Some("image_url" | "image" | "input_image")
            ) {
                return IMAGE_BUDGET_CHARS;
            }
            map.iter()
                .map(|(k, v)| k.len() + message_char_len(v) + 4)
                .sum()
        }
        Value::Number(_) => 8,
        Value::Bool(_) | Value::Null => 4,
    }
}

/// Zero-allocation character-weight estimate for one wire message, optionally excluding OpenAI
/// `reasoning_content` / `reasoning` / `reasoning_details` fields or Responses API `reasoning`
/// items that are stripped on completed prior turns.
pub(super) fn wire_message_char_len(val: &Value, include_reasoning: bool) -> usize {
    if val.get("role").and_then(Value::as_str) != Some("assistant") {
        return message_char_len(val);
    }
    let Some(map) = val.as_object() else {
        return message_char_len(val);
    };
    if let Some(items) = map.get("_responses_items").and_then(Value::as_array) {
        return items
            .iter()
            .filter(|it| {
                include_reasoning || it.get("type").and_then(Value::as_str) != Some("reasoning")
            })
            .map(message_char_len)
            .sum();
    }
    if include_reasoning {
        return message_char_len(val);
    }
    map.iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "reasoning_content" | "reasoning" | "reasoning_details"
            )
        })
        .map(|(k, v)| k.len() + message_char_len(v) + 4)
        .sum()
}

/// Wire character weight of `messages` matching what `build_request_body` actually transmits
/// (completed prior turns' OpenAI reasoning items are excluded, and active OpenAI reasoning is
/// only counted when `send_active_reasoning` is enabled by resolved model capabilities).
pub(super) fn history_wire_char_len(
    messages: &[Value],
    protocol: ApiProtocol,
    active_turn_start: usize,
    send_active_reasoning: bool,
) -> usize {
    messages
        .iter()
        .enumerate()
        .map(|(idx, msg)| {
            let keep_reasoning = protocol == ApiProtocol::Anthropic
                || (send_active_reasoning && idx >= active_turn_start);
            wire_message_char_len(msg, keep_reasoning)
        })
        .sum()
}
/// Extract any `[live steer from ...]` user instruction text(s) from a message (works for both
/// standalone OpenAI user messages and Anthropic user messages where steers are merged alongside
/// `tool_result` blocks).
fn extract_live_steer_texts(msg: &Value) -> Vec<String> {
    if msg.get("role").and_then(Value::as_str) != Some("user") {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        if s.starts_with("[live steer from ") {
            out.push(s.to_string());
        }
    } else if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        for blk in arr {
            if blk.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(s) = blk.get("text").and_then(Value::as_str) {
                    if s.starts_with("[live steer from ") {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

/// True when `msg` is SOLELY a synthetic `[harness]` control/budget note or mid-turn
/// `[live steer from ...]` injection rather than a user message carrying an original instruction.
fn is_harness_or_steer_note(msg: &Value) -> bool {
    let matches_prefix = |s: &str| s.starts_with("[harness]") || s.starts_with("[live steer from ");
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        return matches_prefix(s);
    }
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        let mut saw_text = false;
        for b in arr {
            if let Some(t) = b.get("text").and_then(Value::as_str) {
                saw_text = true;
                if !matches_prefix(t) {
                    return false;
                }
            }
        }
        return saw_text;
    }
    false
}

/// True when `msg` starts a clean human user turn (never an Anthropic `tool_result`, `[harness]`,
/// or mid-turn `[live steer ...]` injection).
pub(super) fn is_clean_turn_start(msg: &Value, protocol: ApiProtocol) -> bool {
    if msg.get("role").and_then(Value::as_str) != Some("user") || is_harness_or_steer_note(msg) {
        return false;
    }
    match protocol {
        ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => true,
        ApiProtocol::Anthropic => {
            !msg.get("content")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                })
        }
    }
}

/// Result of a low-water-mark trim & compaction pass.
#[derive(Debug, Default)]
pub(super) struct TrimOutcome {
    /// Original messages removed or replaced (for lossless `.archive.jsonl` persistence).
    pub(super) archived: Vec<Value>,
    /// Number of messages removed from `messages`.
    pub(super) dropped_messages: usize,
    /// Number of older assistant messages whose bulky OpenAI reasoning scratchpad was stripped.
    pub(super) stripped_reasoning: usize,
    /// Number of older large tool outputs compacted in place.
    pub(super) compacted_outputs: usize,
    /// Total character savings across both drops and in-place compactions.
    pub(super) saved_chars: usize,
    /// Front message slots retired for bookmarks, including a split active root (Stage 2).
    pub(super) front_dropped: usize,
    /// Start index and count of messages removed inside Stage 3 (after `front_dropped` was drained).
    pub(super) inner_cut_start: usize,
    pub(super) inner_dropped: usize,
    /// True when Stage 3 intra-turn trimming ran while keeping the active turn root pinned.
    pub(super) pinned_root: bool,
    /// Exact remapped index of the active turn's root message after all stages complete.
    pub(super) new_active_turn_start: usize,
    /// Exact block index of the active turn's opening instruction inside `messages[new_active_turn_start]`
    /// (non-zero only when Anthropic merged the new prompt into a prior trailing `user` message).
    pub(super) new_active_root_block_idx: usize,
}

impl TrimOutcome {
    pub(super) fn did_work(&self) -> bool {
        self.dropped_messages > 0 || self.compacted_outputs > 0 || self.stripped_reasoning > 0
    }
}

/// Compact a single large string (`> COMPACT_TOOL_OUTPUT_THRESHOLD_CHARS`) to head + tail summary.
fn compact_tool_text(s: &str, archive_hint: Option<&Path>) -> Option<(String, usize)> {
    if s.len() <= COMPACT_TOOL_OUTPUT_THRESHOLD_CHARS {
        return None;
    }
    let head_end = s.floor_char_boundary(COMPACT_TOOL_HEAD_CHARS.min(s.len()));
    let tail_start = s.ceil_char_boundary(s.len().saturating_sub(COMPACT_TOOL_TAIL_CHARS));
    if tail_start <= head_end {
        return None;
    }
    let omitted = tail_start.saturating_sub(head_end);
    let marker = match archive_hint {
        Some(path) => format!(
            "…[compacted ~{omitted} chars from earlier tool output; full copy archived at {}]…",
            path.display()
        ),
        None => format!(
            "…[compacted ~{omitted} chars from earlier tool output; full copy in session archive]…"
        ),
    };
    let compact = format!("{}\n{marker}\n{}", &s[..head_end], &s[tail_start..]);
    if compact.len() >= s.len() {
        return None;
    }
    let saved = s.len() - compact.len();
    Some((compact, saved))
}

/// Stage 1: compact large older tool outputs (`> 2,000` chars) in-place across all completed
/// prior turns (`< active_turn_start`) and older intra-turn steps outside the last 3 assistant
/// step groups so earlier user instructions & decisions survive long tool-heavy horizons.
fn compact_older_tool_outputs(
    messages: &mut [Value],
    protocol: ApiProtocol,
    active_turn_start: usize,
    mut rem_chars: usize,
    target_chars: usize,
    archive_hint: Option<&Path>,
    out: &mut TrimOutcome,
) -> usize {
    let asst_starts: Vec<usize> = (0..messages.len())
        .filter(|&i| messages[i].get("role").and_then(Value::as_str) == Some("assistant"))
        .collect();
    let recent_asst_cutoff = if asst_starts.len() > KEEP_RECENT_UNCOMPACTED_STEPS {
        asst_starts[asst_starts.len() - KEEP_RECENT_UNCOMPACTED_STEPS]
    } else {
        0
    };
    let cutoff = active_turn_start
        .min(messages.len())
        .max(recent_asst_cutoff);
    if cutoff == 0 {
        return rem_chars;
    }

    for msg in &mut messages[..cutoff] {
        if rem_chars <= target_chars {
            break;
        }
        match protocol {
            ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                if msg.get("role").and_then(Value::as_str) != Some("tool") {
                    continue;
                }
                let Some(orig_text) = msg.get("content").and_then(Value::as_str) else {
                    continue;
                };
                if let Some((compact, saved)) = compact_tool_text(orig_text, archive_hint) {
                    out.archived.push(msg.clone());
                    if let Some(obj) = msg.as_object_mut() {
                        obj.insert("content".into(), Value::String(compact));
                    }
                    out.compacted_outputs += 1;
                    out.saved_chars = out.saved_chars.saturating_add(saved);
                    rem_chars = rem_chars.saturating_sub(saved);
                }
            }
            ApiProtocol::Anthropic => {
                if msg.get("role").and_then(Value::as_str) != Some("user") {
                    continue;
                }
                let orig_snapshot = msg.clone();
                let mut msg_saved = 0usize;
                let mut msg_compacted = 0usize;
                if let Some(arr) = msg.get_mut("content").and_then(Value::as_array_mut) {
                    for blk in arr.iter_mut() {
                        if blk.get("type").and_then(Value::as_str) != Some("tool_result") {
                            continue;
                        }
                        if let Some(orig_text) = blk.get("content").and_then(Value::as_str) {
                            if let Some((compact, saved)) =
                                compact_tool_text(orig_text, archive_hint)
                            {
                                if let Some(obj) = blk.as_object_mut() {
                                    obj.insert("content".into(), Value::String(compact));
                                }
                                msg_saved = msg_saved.saturating_add(saved);
                                msg_compacted += 1;
                            }
                        }
                    }
                }
                if msg_compacted > 0 {
                    out.archived.push(orig_snapshot);
                    out.compacted_outputs += msg_compacted;
                    out.saved_chars = out.saved_chars.saturating_add(msg_saved);
                    rem_chars = rem_chars.saturating_sub(msg_saved);
                }
            }
        }
    }
    rem_chars
}

/// Stage 0 (OpenAI): strip bulky stale `reasoning_content` / `reasoning` / `reasoning_details`
/// (`> 2,000` chars) from older assistant steps in the active turn (outside the last 3 assistant
/// steps) BEFORE compacting read source-file tool outputs, archiving originals losslessly.
fn strip_older_openai_reasoning(
    messages: &mut [Value],
    last_turn_start: usize,
    mut rem_chars: usize,
    target_chars: usize,
    out: &mut TrimOutcome,
) -> usize {
    let asst_starts: Vec<usize> = (last_turn_start..messages.len())
        .filter(|&i| messages[i].get("role").and_then(Value::as_str) == Some("assistant"))
        .collect();
    let recent_asst_cutoff = if asst_starts.len() > KEEP_RECENT_UNCOMPACTED_STEPS {
        asst_starts[asst_starts.len() - KEEP_RECENT_UNCOMPACTED_STEPS]
    } else {
        return rem_chars;
    };
    for msg in &mut messages[last_turn_start..recent_asst_cutoff] {
        if rem_chars <= target_chars {
            break;
        }
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let before = wire_message_char_len(msg, true);
        let without = wire_message_char_len(msg, false);
        let saved = before.saturating_sub(without);
        if saved <= COMPACT_TOOL_OUTPUT_THRESHOLD_CHARS {
            continue;
        }
        out.archived.push(msg.clone());
        if let Some(obj) = msg.as_object_mut() {
            obj.remove("reasoning_content");
            obj.remove("reasoning");
            obj.remove("reasoning_details");
            if let Some(items) = obj
                .get_mut("_responses_items")
                .and_then(Value::as_array_mut)
            {
                items.retain(|it| it.get("type").and_then(Value::as_str) != Some("reasoning"));
            }
        }
        out.stripped_reasoning += 1;
        out.saved_chars = out.saved_chars.saturating_add(saved);
        rem_chars = rem_chars.saturating_sub(saved);
    }
    rem_chars
}

/// Layered 70% low-water-mark context budgeting:
/// 0. (OpenAI) Strip bulky stale `reasoning_content` (`> 2,000` chars) from older active-turn
///    assistant steps outside the last 3 BEFORE compacting source-file tool outputs.
/// 1. Compact large older tool outputs (`> 2,000` chars) across completed prior turns and older
///    intra-turn steps outside the last 3 assistant steps BEFORE dropping any user turns.
/// 2. If still above `max_chars`, drop oldest complete prior user turns down to 70% target.
/// 3. If a single active turn still exceeds `max_chars`, pin `messages[0]` (the root prompt) and
///    drop the oldest complete assistant+tool step groups down to the 70% target (keeping at least
///    the last 2).
///
/// Never splits an active tool pair or drops the opening user task prompt of the active turn
/// (`messages[active_turn_start]`), even when that prompt literally begins with `[harness]`.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn trim_history_low_water(
    messages: &mut Vec<Value>,
    max_chars: usize,
    protocol: ApiProtocol,
    active_turn_start: usize,
    send_active_reasoning: bool,
    archive_hint: Option<&Path>,
) -> TrimOutcome {
    trim_history_low_water_at_root(
        messages,
        max_chars,
        protocol,
        active_turn_start,
        0,
        send_active_reasoning,
        archive_hint,
    )
}

pub(super) fn trim_history_low_water_at_root(
    messages: &mut Vec<Value>,
    max_chars: usize,
    protocol: ApiProtocol,
    active_turn_start: usize,
    active_root_block_idx: usize,
    send_active_reasoning: bool,
    archive_hint: Option<&Path>,
) -> TrimOutcome {
    let mut active_start = active_turn_start.min(messages.len());
    let mut root_block_idx = active_root_block_idx;
    let mut out = TrimOutcome {
        new_active_turn_start: active_start,
        new_active_root_block_idx: root_block_idx,
        ..TrimOutcome::default()
    };
    let total_chars =
        history_wire_char_len(messages, protocol, active_start, send_active_reasoning);
    if total_chars <= max_chars {
        return out;
    }

    let target_chars = (max_chars.saturating_mul(TRIM_LOW_WATER_NUM) / TRIM_LOW_WATER_DEN).max(1);

    // Stage 0 (OpenAI): strip stale active-turn reasoning scratchpad before erasing source code!
    let mut cur_total = if matches!(protocol, ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses)
        && send_active_reasoning
        && messages.len() > 2
    {
        strip_older_openai_reasoning(messages, active_start, total_chars, target_chars, &mut out)
    } else {
        total_chars
    };

    // Stage 1: only if still over `max_chars`, compact bloated older tool outputs FIRST so early
    // user rules & decisions survive!
    if cur_total > max_chars && messages.len() > 2 {
        cur_total = compact_older_tool_outputs(
            messages,
            protocol,
            active_start,
            cur_total,
            target_chars,
            archive_hint,
            &mut out,
        );
    }

    // Stage 2: only if still over `max_chars` after tool compaction, drop oldest complete prior
    // turns strictly BEFORE `active_start`, treating `active_start` as an authoritative turn
    // boundary regardless of literal user text (e.g. a user prompt starting with `[harness]`).
    if cur_total > max_chars && active_start > 0 {
        let sizes: Vec<usize> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                wire_message_char_len(
                    m,
                    protocol == ApiProtocol::Anthropic
                        || (send_active_reasoning && idx >= active_start),
                )
            })
            .collect();
        let mut remaining_chars = cur_total;
        let mut start: usize = 0;
        while remaining_chars > target_chars && start < active_start {
            let next_start = ((start + 1)..active_start)
                .find(|&idx| is_clean_turn_start(&messages[idx], protocol))
                .unwrap_or(active_start);
            if next_start >= messages.len() {
                break;
            }
            let dropped_slice: usize = sizes[start..next_start].iter().sum();
            remaining_chars = remaining_chars.saturating_sub(dropped_slice);
            start = next_start;
        }
        if start > 0 && start < messages.len() {
            // If Anthropic merged the new turn's root text into a prior trailing `user` message
            // (e.g. after an empty wrap left `[tool_result]`) and we are dropping the preceding
            // prior turn `0..active_start`, split off & archive the stale prefix blocks so no
            // orphaned `tool_result` remains and the active root becomes a clean standalone user
            // message at `messages[0]`.
            let mut split_prefix_archive: Option<Value> = None;
            let mut split_saved_chars: usize = 0;
            if protocol == ApiProtocol::Anthropic && start == active_start && root_block_idx > 0 {
                if let Some(merged_msg) = messages.get_mut(active_start) {
                    let can_split = merged_msg
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| root_block_idx < arr.len());
                    if can_split {
                        let before_len = wire_message_char_len(merged_msg, true);
                        let prefix = merged_msg
                            .get_mut("content")
                            .and_then(Value::as_array_mut)
                            .map(|arr| {
                                let kept = arr.split_off(root_block_idx);
                                std::mem::replace(arr, kept)
                            });
                        if let Some(prefix_blocks) = prefix {
                            let after_len = wire_message_char_len(merged_msg, true);
                            split_saved_chars = before_len.saturating_sub(after_len);
                            split_prefix_archive =
                                Some(json!({ "role": "user", "content": prefix_blocks }));
                            root_block_idx = 0;
                        }
                    }
                }
            }
            out.saved_chars += sizes[..start].iter().sum::<usize>() + split_saved_chars;
            // A split removes the prior turn's last user blocks even though the
            // active root still occupies their message slot. No completed bookmark
            // can follow that root. Retire marks ending in the split slot as well.
            out.front_dropped = start + usize::from(split_prefix_archive.is_some());
            out.dropped_messages += start;
            out.archived.extend(messages.drain(0..start));
            if let Some(prefix_msg) = split_prefix_archive {
                out.archived.push(prefix_msg);
            }
            active_start = active_start.saturating_sub(start);
            cur_total = remaining_chars.saturating_sub(split_saved_chars);
        }
    }

    // Stage 3: if the active turn STILL exceeds `max_chars`, pin the active root message at
    // `messages[active_start]` (even if its literal text begins with `[harness]`, or if it still
    // shares a merged Anthropic user message containing our active prompt block) and drop the
    // oldest complete assistant+tool step groups down to the 70% target, keeping at least 2.
    if cur_total > max_chars && messages.len() > active_start.saturating_add(4) {
        let cur_sizes: Vec<usize> = messages
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                wire_message_char_len(
                    m,
                    protocol == ApiProtocol::Anthropic
                        || (send_active_reasoning && idx >= active_start),
                )
            })
            .collect();
        let pin_root = messages.get(active_start).is_some_and(|m| {
            m.get("role").and_then(Value::as_str) == Some("user")
                && (root_block_idx > 0
                    || !m
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            arr.iter().any(|b| {
                                b.get("type").and_then(Value::as_str) == Some("tool_result")
                            })
                        }))
        });
        let prefix_len = if pin_root {
            active_start.saturating_add(1)
        } else {
            active_start
        };
        let asst_starts: Vec<usize> = (prefix_len..messages.len())
            .filter(|&i| messages[i].get("role").and_then(Value::as_str) == Some("assistant"))
            .collect();
        if asst_starts.len() > 2 {
            let max_cut_idx = asst_starts.len() - 2; // preserve at least last 2 assistant step groups
            let mut rem = cur_total;
            let mut cut = prefix_len;
            for &next_asst in &asst_starts[1..=max_cut_idx] {
                let slice_chars: usize = cur_sizes[cut..next_asst].iter().sum();
                rem = rem.saturating_sub(slice_chars);
                cut = next_asst;
                if rem <= target_chars {
                    break;
                }
            }
            if cut > prefix_len && cut < messages.len() {
                // Preserve any mid-turn owner live-steer instructions inside the trimmed prefix range
                // (never drop live owner guidance during intra-turn trimming) while keeping Anthropic's
                // strict `user`/`assistant` role alternation intact.
                let drained: Vec<Value> = messages.drain(prefix_len..cut).collect();
                let mut pinned_steers: Vec<Value> = Vec::new();
                let mut pinned_steer_texts: Vec<String> = Vec::new();
                let mut archived_dropped: Vec<Value> = Vec::new();
                for msg in drained {
                    let live_steers = extract_live_steer_texts(&msg);
                    if !live_steers.is_empty() {
                        match protocol {
                            ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                                pinned_steers.push(msg);
                            }
                            ApiProtocol::Anthropic => {
                                // Archive full message (including any paired tool_results) while pinning
                                // the live steer text blocks into the pinned root user message.
                                pinned_steer_texts.extend(live_steers);
                                archived_dropped.push(msg);
                            }
                        }
                    } else if is_clean_turn_start(&msg, protocol) {
                        match protocol {
                            ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
                                pinned_steers.push(msg);
                            }
                            ApiProtocol::Anthropic => {
                                if let Some(s) = msg.get("content").and_then(Value::as_str) {
                                    pinned_steer_texts.push(s.to_string());
                                } else if let Some(arr) =
                                    msg.get("content").and_then(Value::as_array)
                                {
                                    for blk in arr {
                                        if let Some(s) = blk.get("text").and_then(Value::as_str) {
                                            pinned_steer_texts.push(s.to_string());
                                        }
                                    }
                                }
                                archived_dropped.push(msg);
                            }
                        }
                    } else {
                        archived_dropped.push(msg);
                    }
                }
                let dropped_count = archived_dropped.len();
                let dropped_chars: usize = archived_dropped.iter().map(message_char_len).sum();
                if !pinned_steers.is_empty() {
                    for (offset, steer_msg) in pinned_steers.into_iter().enumerate() {
                        messages.insert(prefix_len + offset, steer_msg);
                    }
                }
                if !pinned_steer_texts.is_empty() {
                    if let Some(root_msg) = messages.get_mut(active_start).filter(|_| pin_root) {
                        if let Some(blocks) =
                            root_msg.get_mut("content").and_then(Value::as_array_mut)
                        {
                            for s in pinned_steer_texts {
                                blocks.push(json!({ "type": "text", "text": s }));
                            }
                        } else if let Some(orig) = root_msg
                            .get("content")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                        {
                            let mut blocks = vec![json!({ "type": "text", "text": orig })];
                            for s in pinned_steer_texts {
                                blocks.push(json!({ "type": "text", "text": s }));
                            }
                            if let Some(obj) = root_msg.as_object_mut() {
                                obj.insert("content".into(), Value::Array(blocks));
                            }
                        }
                    } else {
                        let blocks: Vec<Value> = pinned_steer_texts
                            .into_iter()
                            .map(|s| json!({ "type": "text", "text": s }))
                            .collect();
                        messages.insert(active_start, json!({ "role": "user", "content": blocks }));
                        active_start = active_start.saturating_add(1);
                    }
                }
                out.saved_chars += dropped_chars;
                out.inner_cut_start = prefix_len;
                out.inner_dropped = dropped_count;
                out.dropped_messages += dropped_count;
                out.archived.extend(archived_dropped);
                out.pinned_root = pin_root;
            }
        }
    }
    out.new_active_turn_start = active_start.min(messages.len());
    out.new_active_root_block_idx = root_block_idx;
    out
}

/// Insert a trim notice without breaking Anthropic's strict `user`/`assistant` role alternation.
/// Returns `(insert_index, inserted_count)` so callers can keep index pointers exact.
pub(super) fn insert_trim_notice(
    messages: &mut Vec<Value>,
    protocol: ApiProtocol,
    note: &str,
    pinned_root: bool,
) -> (usize, usize) {
    let idx = usize::from(pinned_root && !messages.is_empty());
    match protocol {
        ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
            messages.insert(idx, json!({ "role": "user", "content": note }));
            (idx, 1)
        }
        ApiProtocol::Anthropic => {
            if let Some(target) = messages
                .get_mut(0)
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            {
                if let Some(arr) = target.get_mut("content").and_then(Value::as_array_mut) {
                    // Always append after existing user blocks so original root instructions stay
                    // at block 0 and survive subsequent Stage 2 -> Stage 3 trims.
                    arr.push(json!({ "type": "text", "text": note }));
                    return (0, 0);
                }
                if let Some(orig) = target
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                {
                    if let Some(obj) = target.as_object_mut() {
                        obj.insert(
                            "content".into(),
                            Value::Array(vec![
                                json!({ "type": "text", "text": orig }),
                                json!({ "type": "text", "text": note }),
                            ]),
                        );
                    }
                    return (0, 0);
                }
            }
            messages.insert(
                idx,
                json!({ "role": "user", "content": [{ "type": "text", "text": note }] }),
            );
            (idx, 1)
        }
    }
}

/// Splice synthetic `NO_RESULT` tool outputs after any assistant tool calls left unanswered by a
/// mid-turn crash. Pairs each assistant tool-call batch strictly against its immediately following
/// tool-result slice (preventing reused historical IDs from masking later missing results) while
/// preserving strict provider wire invariants (including merging into an adjacent Anthropic `user`
/// message rather than creating consecutive `user` messages).
pub(super) fn repair_unpaired_tool_calls(
    messages: &mut Vec<Value>,
    protocol: ApiProtocol,
) -> usize {
    match protocol {
        ApiProtocol::OpenAi | ApiProtocol::OpenAiResponses => {
            let mut added = 0usize;
            let mut i = 0usize;
            while i < messages.len() {
                if messages[i].get("role").and_then(Value::as_str) != Some("assistant") {
                    i += 1;
                    continue;
                }
                let call_ids: Vec<String> = match protocol {
                    ApiProtocol::OpenAi => messages[i]
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|tc| tc.get("id").and_then(Value::as_str))
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    ApiProtocol::OpenAiResponses => messages[i]
                        .get("_responses_items")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter(|it| {
                                    it.get("type").and_then(Value::as_str) == Some("function_call")
                                })
                                .filter_map(|it| {
                                    it.get("call_id")
                                        .or_else(|| it.get("id"))
                                        .and_then(Value::as_str)
                                })
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    ApiProtocol::Anthropic => unreachable!(),
                };
                if call_ids.is_empty() {
                    i += 1;
                    continue;
                }
                // Scan only the immediately following contiguous `role == "tool"` messages.
                let mut end = i + 1;
                let mut step_answered: HashSet<&str> = HashSet::new();
                while end < messages.len()
                    && messages[end].get("role").and_then(Value::as_str) == Some("tool")
                {
                    if let Some(id) = messages[end].get("tool_call_id").and_then(Value::as_str) {
                        step_answered.insert(id);
                    }
                    end += 1;
                }
                let missing_ids: Vec<String> = call_ids
                    .into_iter()
                    .filter(|id| !step_answered.contains(id.as_str()))
                    .collect();
                if !missing_ids.is_empty() {
                    let stubs: Vec<Value> = missing_ids
                        .iter()
                        .map(|id| {
                            json!({
                                "role": "tool",
                                "tool_call_id": id,
                                "content": NO_RESULT_STUB,
                            })
                        })
                        .collect();
                    let n = stubs.len();
                    messages.splice((i + 1)..(i + 1), stubs);
                    added += n;
                    i = end + n;
                } else {
                    i = end;
                }
            }
            added
        }
        ApiProtocol::Anthropic => {
            let mut added = 0usize;
            let mut i = 0usize;
            while i < messages.len() {
                if messages[i].get("role").and_then(Value::as_str) != Some("assistant") {
                    i += 1;
                    continue;
                }
                let call_ids: Vec<String> = messages[i]
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                            .filter_map(|b| b.get("id").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if call_ids.is_empty() {
                    i += 1;
                    continue;
                }
                // Scan only the immediately following `user` message's `tool_result` blocks.
                let step_answered: HashSet<&str> = messages
                    .get(i + 1)
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                    .and_then(|m| m.get("content").and_then(Value::as_array))
                    .map(|arr| {
                        arr.iter()
                            .filter(|b| {
                                b.get("type").and_then(Value::as_str) == Some("tool_result")
                            })
                            .filter_map(|b| b.get("tool_use_id").and_then(Value::as_str))
                            .collect()
                    })
                    .unwrap_or_default();
                let missing_ids: Vec<String> = call_ids
                    .into_iter()
                    .filter(|id| !step_answered.contains(id.as_str()))
                    .collect();
                if !missing_ids.is_empty() {
                    let blocks: Vec<Value> = missing_ids
                        .iter()
                        .map(|id| {
                            json!({
                                "type": "tool_result",
                                "tool_use_id": id,
                                "content": NO_RESULT_STUB,
                            })
                        })
                        .collect();
                    added += blocks.len();
                    // Merge into an already-adjacent user message to preserve Anthropic alternation.
                    let merged = if let Some(next_msg) = messages.get_mut(i + 1) {
                        if next_msg.get("role").and_then(Value::as_str) == Some("user") {
                            if let Some(arr) =
                                next_msg.get_mut("content").and_then(Value::as_array_mut)
                            {
                                let mut combined = blocks.clone();
                                combined.append(arr);
                                *arr = combined;
                                true
                            } else if let Some(orig_text) = next_msg
                                .get("content")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                            {
                                let mut combined = blocks.clone();
                                combined.push(json!({ "type": "text", "text": orig_text }));
                                if let Some(obj) = next_msg.as_object_mut() {
                                    obj.insert("content".into(), Value::Array(combined));
                                }
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !merged {
                        messages.insert(i + 1, json!({ "role": "user", "content": blocks }));
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            added
        }
    }
}

/// Format a concise user-facing trim notice for the model after low-water-mark trimming/compaction.
pub(super) fn format_trim_note(report: &TrimReport) -> String {
    let action = match (report.dropped_messages, report.compacted_outputs) {
        (d, 0) => format!("trimmed {d} oldest message(s)"),
        (0, c) => format!("compacted {c} older tool output(s)"),
        (d, c) => format!("compacted {c} older tool output(s) and trimmed {d} oldest message(s)"),
    };
    match &report.archive_path {
        Some(path) => format!(
            "[harness] {action} (~{} chars) to stay within context budget; archived at {}",
            report.saved_chars,
            path.display()
        ),
        None => format!(
            "[harness] {action} (~{} chars) to stay within context budget",
            report.saved_chars
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjust_turn_marks_after_trim_drops_evicted_and_shifts_surviving_marks() {
        let mut sess = StoredSession::default();
        for i in 1..=3 {
            sess.messages.push(json!({"role":"user", "content":i}));
            sess.messages.push(json!({"role":"assistant", "content":i}));
            sess.record_turn_mark(&format!("ev-{i}"));
        }
        sess.messages.drain(0..2);
        sess.messages
            .insert(0, json!({"role":"user", "content":"trim note"}));
        sess.adjust_turn_marks_after_trim(2, 0, 0, 0, 1);
        assert_eq!(sess.turn_marks.len(), 2);
        assert_eq!(sess.turn_marks[0].end_msg_idx, 3);
        assert_eq!(sess.turn_marks[1].end_msg_idx, 5);

        // Numeric bookmarks must keep their original identity after front eviction.
        assert!(sess.truncate_at("ev-1").is_err());
        assert!(sess.truncate_at("1").is_err());
        let point = sess.truncate_at("2").expect("surviving bookmark");
        assert_eq!(point.event_id, "ev-2");
        assert_eq!(sess.messages.len(), 3);
        sess.messages
            .push(json!({"role":"user", "content":"branch"}));
        sess.record_turn_mark("ev-branch");
        assert_eq!(sess.turn_marks.last().unwrap().turn, Some(3));
    }

    #[test]
    fn split_anthropic_root_retires_cancelled_turn_without_reusing_its_number() {
        let mut session = StoredSession {
            trim_count: 1,
            messages: vec![
                json!({"role":"user", "content":[{"type":"text","text":"x".repeat(5000)}]}),
                json!({"role":"assistant", "content":[{"type":"text","text":"prior"}]}),
                json!({"role":"user", "content":[{"type":"text","text":"cancelled"}]}),
            ],
            ..Default::default()
        };
        session.record_turn_mark("cancel");
        assert_eq!(session.turn_marks[0].turn, Some(1));
        session.messages[2]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"text","text":"later"}));
        let trim = trim_history_low_water_at_root(
            &mut session.messages,
            1000,
            ApiProtocol::Anthropic,
            2,
            1,
            false,
            None,
        );
        assert_eq!(session.messages[0]["content"][0]["text"], "later");
        session.adjust_turn_marks_after_trim(
            trim.front_dropped,
            trim.inner_cut_start,
            trim.inner_dropped,
            0,
            0,
        );
        session.record_turn_mark("later");
        assert!(session.truncate_at("cancel").is_err());
        assert!(session.truncate_at("1").is_err());
        assert_eq!(session.truncate_at("2").unwrap().event_id, "later");
    }

    #[test]
    fn legacy_and_invalid_bookmarks_fail_closed_when_the_boundary_is_unknown() {
        let mut legacy: StoredSession = serde_json::from_value(json!({
            "messages":[
                {"role":"assistant", "content":"first"},
                {"role":"user", "content":[{"type":"text","text":"new"}]}
            ],
            "turn_marks":[
                {"event_id":"old", "end_msg_idx":1},
                {"event_id":"ambiguous", "end_msg_idx":2},
                {"event_id":"beyond", "end_msg_idx":42},
                {"event_id":"oversized", "end_msg_idx":2, "end_block_idx":5}
            ]
        }))
        .unwrap();
        assert!(legacy.truncate_at("ambiguous").is_err());
        assert!(legacy.truncate_at("beyond").is_err());
        assert!(legacy.truncate_at("oversized").is_err());
        assert_eq!(legacy.truncate_at("1").unwrap().event_id, "old");

        let mut trimmed: StoredSession = serde_json::from_value(json!({
            "messages":[{"role":"assistant", "content":"survivor"}],
            "turn_marks":[{"event_id":"survivor", "end_msg_idx":1}],
            "trim_count":1
        }))
        .unwrap();
        assert!(trimmed.truncate_at("1").is_err());
        assert_eq!(trimmed.truncate_at("survivor").unwrap().turn, None);
    }
}
