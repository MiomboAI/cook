//! Per-address turn workers, live steering, cancel-marker validation, and failure cooldowns.

use super::prompt::{resolve_turn_workdir, PromptCache, SessionSurgerySupport};
use super::reply::{
    failure_notice_signature, is_failover_eligible, is_provider_error_reply, is_reset_command,
    is_silence_reply, is_transient_rate_limit, is_unresumable_session_error, strip_think_blocks,
};
use super::usage::merge_thread_usage;
use crate::engine::{
    Engine, EngineRegistry, InterruptMask, ProgressCallback, TurnInterrupt, TurnOutcome,
    TurnRequest,
};
use crate::error::Error;
use crate::store::{
    create_private_dirs, event_payload_hash, fnv1a_hex, iso_utc, next_id, now_ms,
    payload_hash_matches, read_regular_file_nofollow, verify_owned_dir_no_symlink,
    write_json_atomic, write_json_atomic_ephemeral, write_private_atomic, Address, CompleteOutcome,
    Event, EventKind, EventLog, FileIdentity, InboxSpool, Layout, LogDirection, NewMemoryEntry,
    Outbound, OutboxSpool, PromoteMeta, RevalidateOutcome, SpooledEvent, TaskStatus, ThreadConfig,
    ThreadRecord, ThreadStore, TimerStore, TrustTier, TurnProgress, EXPLICIT_RESET_REPLY,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STREAM_INITIAL_DELAY: Duration = Duration::from_millis(300);
const STREAM_UPDATE_INTERVAL: Duration = Duration::from_millis(600);
const PROGRESS_INITIAL_DELAY: Duration = Duration::from_millis(200);
const PROGRESS_UPDATE_INTERVAL: Duration = Duration::from_millis(700);
const STREAM_MIN_CHARS: usize = 40;
const FAILURE_NOTICE_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_TRACKED_FAILURE_NOTICES: usize = 512;
const MAX_EVENT_ATTEMPTS: u32 = 3;
const DELIVERY_RETRY_BASE_MS: u64 = 120;
const DELIVERY_RETRY_MAX_MS: u64 = 1_500;
const PUBLISHED_RECEIPT_TTL_MS: u64 = 600_000;
const MAX_PUBLISHED_RECEIPTS: usize = 256;
/// Retention window for durable per-scope consumption records (`state/prepared/consumed.jsonl`)
/// and promotion occurrence bindings, decoupled from the 256-file full-reply cache (R9-01/R10-03).
/// Unexpired records are NEVER evicted by count; periodic compaction strips strictly expired rows.
const CONSUMED_LEDGER_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
const CONSUMED_LEDGER_COMPACT_EVERY: usize = 4_096;
const MAX_CONTINUITY_RECORDS: usize = 10;
const MAX_CONTINUITY_RECORD_CHARS: usize = 1_600;
const MAX_CONTINUITY_TOTAL_CHARS: usize = 8_000;
const FALLBACK_CATCHUP_MAX_CHARS: usize = 4_000;
const FALLBACK_CATCHUP_OMITTED_HEADER: &str =
    "[earlier fallback outcomes omitted; query `cook ctl memory` or inspect state/memory/events.jsonl for full history]";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ConsumedScopeRecord {
    scope: String,
    addr: Address,
    event_id: String,
    payload_hash: String,
    ts_ms: u64,
}

#[derive(Debug, Default)]
struct ConsumedLedgerState {
    loaded: bool,
    /// True after any startup or runtime read failure on `consumed.jsonl`. While true, a
    /// temporarily absent path (e.g., during the `rmdir` -> `rename` repair gap) is NEVER treated
    /// as a clean empty ledger; admissions remain deferred until a regular `consumed.jsonl` file
    /// is present and successfully parsed (R11-01).
    needs_recovery: bool,
    /// `(dev, ino)` of the regular `consumed.jsonl` file last loaded/written so an external
    /// replacement or post-gap restoration always triggers a reload & merge.
    file_id: Option<FileIdentity>,
    entries: HashMap<String, ConsumedScopeRecord>,
    appends_since_compact: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PreparedDelivery {
    addr: Address,
    event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload_hash: Option<String>,
    #[serde(default = "default_prepared_state")]
    state: String,
    #[serde(default)]
    delivery_attempts: u32,
    #[serde(default)]
    next_retry_ms: u64,
    #[serde(default)]
    updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outbox_file: Option<String>,
    outbound: Outbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryOutcome {
    Done { receipt_persisted: bool },
    PendingRetry,
}

fn default_prepared_state() -> String {
    "pending".to_string()
}

fn delivery_backoff_ms(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(4);
    (DELIVERY_RETRY_BASE_MS.saturating_mul(1u64 << shift)).min(DELIVERY_RETRY_MAX_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteerPolicy {
    Allow,
    CancelOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SystemPromptNeed {
    Required,
    OnlyIfChanged,
}

enum ExecutionClaim {
    Claimed,
    UncertainPriorAttempt,
    StorageUnavailable(String),
}

enum UncertainLookup {
    Absent,
    Present(String),
    StorageUnavailable(String),
}

enum PromotionBindingCheck {
    NotBound,
    Matched,
    Conflicting(String),
    StorageUnavailable(String),
}

enum PreparedDiskCheck {
    Missing,
    Valid(Box<PreparedDelivery>),
    CorruptOrInvalid(String),
    StorageUnavailable(String),
}

enum PreparedLookup {
    Missing,
    Valid {
        delivery: Box<PreparedDelivery>,
        persisted_on_disk: bool,
    },
    CorruptOrInvalid(String),
    StorageUnavailable(String),
}

enum SteerAppliedDisposition<'a> {
    Retire { parent_event_id: &'a str },
    QuarantineUncertain { reason: &'a str },
}

#[derive(Clone, serde::Serialize)]
struct ActiveTurn {
    addr: Address,
    sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trust: Option<TrustTier>,
    kind: EventKind,
    started_ms: u64,
    queued: usize,
    prompt_preview: String,
}

struct QueueState {
    queues: HashMap<Address, VecDeque<SpooledEvent>>,
    active: HashSet<Address>,
    waiting: VecDeque<Address>,
    running: HashMap<Address, ActiveTurn>,
    in_flight_files: HashSet<PathBuf>,
    delivery_retry_at: HashMap<PathBuf, u64>,
    accepting: bool,
}

pub(super) struct KernelCore {
    layout: Layout,
    engines: EngineRegistry,
    inbox: InboxSpool,
    outbox: OutboxSpool,
    threads: ThreadStore,
    timers: TimerStore,
    event_log: EventLog,
    state: Mutex<QueueState>,
    scan_lock: Mutex<()>,
    active_file_lock: Mutex<()>,
    prompt_cache: Mutex<PromptCache>,
    last_failure_notice: Mutex<HashMap<Address, (String, Instant)>>,
    pending_prepared_mem: Mutex<HashMap<String, PreparedDelivery>>,
    unpersisted_published: Mutex<HashMap<String, (Event, PreparedDelivery, u64)>>,
    consumed_scopes: Mutex<ConsumedLedgerState>,
    drained: Condvar,
    current_exe: String,
    path_with_shim: String,
    max_concurrent: usize,
}

impl KernelCore {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        layout: Layout,
        engine: Arc<dyn Engine>,
        fallback_engine: Option<Arc<dyn Engine>>,
        inbox: InboxSpool,
        outbox: OutboxSpool,
        threads: ThreadStore,
        timers: TimerStore,
        event_log: EventLog,
        current_exe: String,
        path_with_shim: String,
        max_concurrent: usize,
    ) -> Arc<Self> {
        let initial_consumed = match Self::load_consumed_ledger(&layout) {
            Ok((file_id, entries)) => ConsumedLedgerState {
                loaded: true,
                needs_recovery: false,
                file_id,
                entries,
                appends_since_compact: 0,
            },
            Err(err) => {
                eprintln!(
                    "kernel: consumed ledger unreadable at startup (holding affected admissions until repaired): {err}"
                );
                ConsumedLedgerState {
                    loaded: false,
                    needs_recovery: true,
                    file_id: None,
                    entries: HashMap::new(),
                    appends_since_compact: 0,
                }
            }
        };
        let should_migrate = initial_consumed.loaded && !initial_consumed.needs_recovery;
        let engines = EngineRegistry::new(layout.clone(), engine, fallback_engine);
        let core = Arc::new(Self {
            layout,
            engines,
            inbox,
            outbox,
            threads,
            timers,
            event_log,
            state: Mutex::new(QueueState {
                queues: HashMap::new(),
                active: HashSet::new(),
                waiting: VecDeque::new(),
                running: HashMap::new(),
                in_flight_files: HashSet::new(),
                delivery_retry_at: HashMap::new(),
                accepting: true,
            }),
            scan_lock: Mutex::new(()),
            active_file_lock: Mutex::new(()),
            prompt_cache: Mutex::new(PromptCache::default()),
            last_failure_notice: Mutex::new(HashMap::new()),
            pending_prepared_mem: Mutex::new(HashMap::new()),
            unpersisted_published: Mutex::new(HashMap::new()),
            consumed_scopes: Mutex::new(initial_consumed),
            drained: Condvar::new(),
            current_exe,
            path_with_shim,
            max_concurrent: max_concurrent.max(1),
        });
        if should_migrate {
            core.migrate_existing_published_receipts();
        }
        core
    }

    pub(super) fn current_exe(&self) -> &str {
        &self.current_exe
    }

    pub(super) fn engine_info(&self) -> Value {
        self.engines.default_engine().info()
    }

    pub(super) fn fallback_info(&self) -> Option<Value> {
        self.engines.default_fallback().map(|e| e.info())
    }

    pub(super) fn next_timer_fire_ms(&self) -> Option<u64> {
        self.timers.next_fire_at_ms()
    }

    pub(super) fn has_active_turns(&self) -> bool {
        !self
            .state
            .lock()
            .expect("queue lock poisoned")
            .active
            .is_empty()
    }

    pub(super) fn has_waiting_addresses(&self) -> bool {
        !self
            .state
            .lock()
            .expect("queue lock poisoned")
            .waiting
            .is_empty()
    }

    pub(super) fn next_delivery_retry_ms(&self) -> Option<u64> {
        let delivery_min = self
            .state
            .lock()
            .expect("queue lock poisoned")
            .delivery_retry_at
            .values()
            .copied()
            .min();
        let receipt_min = self
            .unpersisted_published
            .lock()
            .expect("unpersisted published lock poisoned")
            .values()
            .map(|(_, _, due)| *due)
            .min();
        match (delivery_min, receipt_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn record_unpersisted_published(&self, event: &Event, prep: &PreparedDelivery) {
        let key = Self::prepared_scope_key(event);
        let due = now_ms().saturating_add(delivery_backoff_ms(1));
        self.unpersisted_published
            .lock()
            .expect("unpersisted published lock poisoned")
            .insert(key, (event.clone(), prep.clone(), due));
    }

    fn retry_unpersisted_published(&self, now: u64) {
        let due_entries: Vec<(String, Event, PreparedDelivery)> = {
            let guard = self
                .unpersisted_published
                .lock()
                .expect("unpersisted published lock poisoned");
            if guard.is_empty() {
                return;
            }
            guard
                .iter()
                .filter(|(_, (_, _, due))| *due <= now)
                .map(|(k, (ev, prep, _))| (k.clone(), ev.clone(), prep.clone()))
                .collect()
        };
        for (key, ev, prep) in due_entries {
            match self.save_prepared(&ev, &prep) {
                Ok(()) => {
                    self.unpersisted_published
                        .lock()
                        .expect("unpersisted published lock poisoned")
                        .remove(&key);
                    self.clear_inflight_claim(&ev);
                }
                Err(_) => {
                    if let Some((_, _, due)) = self
                        .unpersisted_published
                        .lock()
                        .expect("unpersisted published lock poisoned")
                        .get_mut(&key)
                    {
                        *due = now.saturating_add(delivery_backoff_ms(1));
                    }
                }
            }
        }
    }

    pub(super) fn enqueue_new_inbox_files(self: &Arc<Self>) -> bool {
        let _scan_guard = self.scan_lock.lock().expect("scan lock poisoned");
        let now = now_ms();
        self.retry_unpersisted_published(now);
        let already_seen = {
            let mut guard = self.state.lock().expect("queue lock poisoned");
            if !guard.accepting {
                return false;
            }
            guard
                .delivery_retry_at
                .retain(|p, &mut due| due > now && p.exists());
            let mut seen = guard.in_flight_files.clone();
            for p in guard.delivery_retry_at.keys() {
                seen.insert(p.clone());
            }
            seen
        };
        let pending = match self.inbox.scan_excluding(&already_seen) {
            Ok(list) => list,
            Err(err) => {
                eprintln!("kernel: inbox scan failed: {err}");
                return false;
            }
        };
        let mut enqueued = false;
        let mut to_spawn = Vec::new();
        {
            let mut guard = self.state.lock().expect("queue lock poisoned");
            if !guard.accepting {
                return false;
            }
            for spooled in pending {
                if !spooled.path.exists() {
                    continue;
                }
                if guard
                    .delivery_retry_at
                    .get(&spooled.path)
                    .is_some_and(|&due| due > now)
                {
                    continue;
                }
                if !guard.in_flight_files.insert(spooled.path.clone()) {
                    continue;
                }
                let addr = spooled.event.addr.clone();
                enqueued = true;
                guard
                    .queues
                    .entry(addr.clone())
                    .or_default()
                    .push_back(spooled);
                if !guard.active.contains(&addr) && !guard.waiting.contains(&addr) {
                    guard.waiting.push_back(addr);
                }
            }
            while guard.active.len() < self.max_concurrent {
                let Some(addr) = guard.waiting.pop_front() else {
                    break;
                };
                if guard.queues.get(&addr).is_none_or(VecDeque::is_empty) {
                    continue;
                }
                guard.active.insert(addr.clone());
                to_spawn.push(addr);
            }
        }
        for (idx, addr) in to_spawn.iter().enumerate() {
            let core = Arc::clone(self);
            let spawn_addr = addr.clone();
            if let Err(err) = thread::Builder::new()
                .name("cook-turn".into())
                .spawn(move || core.run_address_worker(spawn_addr))
            {
                eprintln!("kernel: failed spawning worker thread for {addr}: {err}");
                let mut guard = self.state.lock().expect("queue lock poisoned");
                // Re-queue only the unspawned addresses from this batch so active workers
                // between turns are never duplicated.
                for failed_addr in &to_spawn[idx..] {
                    guard.active.remove(failed_addr);
                    if !guard.waiting.contains(failed_addr) {
                        guard.waiting.push_back(failed_addr.clone());
                    }
                }
                if guard.active.is_empty() {
                    self.drained.notify_all();
                }
                break;
            }
        }
        if enqueued {
            self.write_active_snapshot();
        }
        enqueued
    }

    fn write_active_snapshot(&self) {
        // Serialize (snapshot -> atomic rename) so an older snapshot can never overwrite a newer one.
        let _file_guard = self
            .active_file_lock
            .lock()
            .expect("active file lock poisoned");
        let mut turns: Vec<ActiveTurn> = {
            let guard = self.state.lock().expect("queue lock poisoned");
            guard
                .running
                .iter()
                .map(|(addr, info)| {
                    let mut snap = info.clone();
                    snap.queued = guard.queues.get(addr).map_or(0, VecDeque::len);
                    snap
                })
                .collect()
        };
        turns.sort_by(|a, b| {
            a.started_ms
                .cmp(&b.started_ms)
                .then_with(|| a.addr.cmp(&b.addr))
        });
        let _ = write_json_atomic_ephemeral(
            &self.layout.active_turns_path(),
            &json!({
                "pid": std::process::id(),
                "updated_ms": now_ms(),
                "active": turns,
            }),
        );
    }

    pub(super) fn fire_due_timers(&self) -> bool {
        let now = now_ms();
        let due = match self.timers.list_due(now) {
            Ok(list) => list,
            Err(err) => {
                eprintln!("kernel: timer scan failed: {err}");
                return false;
            }
        };
        let mut fired = false;
        for (path, entry) in due {
            // Atomically claim the timer file BEFORE pushing or rescheduling so a concurrently
            // cancelled recurring timer can never be resurrected.
            let claimed = match self.timers.claim(&path) {
                Ok(Some(c)) => c,
                Ok(None) => continue,
                Err(err) => {
                    eprintln!("kernel: failed claiming due timer {}: {err}", entry.id);
                    continue;
                }
            };
            let event_id = format!("timer-{}-{}", entry.id, entry.fire_at_ms);
            let event = Event::signal(
                event_id.clone(),
                entry.addr.clone(),
                "timer",
                format!("Wake-up: {}", entry.prompt),
                now,
            );
            match self.inbox.push_with_key(&event_id, &event) {
                Ok(_) => {
                    fired = true;
                    if let Err(err) = self.timers.finish_fired(&claimed, &entry, now) {
                        eprintln!("kernel: failed finishing due timer {}: {err}", entry.id);
                    }
                }
                Err(err) => {
                    eprintln!("kernel: failed spooling due timer {}: {err}", entry.id);
                    // Restore timer file so it retries on the next tick.
                    let _ = fs::rename(&claimed, &path);
                }
            }
        }
        fired
    }

    fn run_address_worker(self: Arc<Self>, mut addr: Address) {
        loop {
            let next = {
                let mut guard = self.state.lock().expect("queue lock poisoned");
                let item = if guard.accepting {
                    guard.queues.get_mut(&addr).and_then(VecDeque::pop_front)
                } else {
                    None
                };
                if item.is_none() {
                    if guard.queues.get(&addr).is_some_and(VecDeque::is_empty) {
                        guard.queues.remove(&addr);
                    }
                    guard.active.remove(&addr);
                    // Reuse this worker thread immediately for any waiting address.
                    if guard.accepting {
                        if let Some(next_addr) = guard.waiting.pop_front() {
                            if guard.queues.get(&next_addr).is_some_and(|q| !q.is_empty()) {
                                guard.active.insert(next_addr.clone());
                                addr = next_addr;
                                continue;
                            }
                        }
                    }
                    if guard.active.is_empty() {
                        self.drained.notify_all();
                    }
                    return;
                }
                item
            };
            if let Some(spooled) = next {
                // Revalidate the queued inbox entry against live disk state BEFORE any admission,
                // promotion check, or model exposure so retracted files (e.g., synchronously
                // consumed worker signals) and replaced/repaired files (e.g., live-repaired
                // promotion continuations) are never admitted from stale RAM snapshots.
                match self.inbox.revalidate_spooled(self.layout.root(), &spooled) {
                    RevalidateOutcome::Unchanged => {}
                    RevalidateOutcome::Retracted => {
                        {
                            let mut guard = self.state.lock().expect("queue lock poisoned");
                            guard.in_flight_files.remove(&spooled.path);
                            guard.delivery_retry_at.remove(&spooled.path);
                        }
                        self.write_active_snapshot();
                        continue;
                    }
                    RevalidateOutcome::ChangedOrReplaced => {
                        {
                            let mut guard = self.state.lock().expect("queue lock poisoned");
                            guard.in_flight_files.remove(&spooled.path);
                            guard.delivery_retry_at.remove(&spooled.path);
                        }
                        let _ = self.enqueue_new_inbox_files();
                        self.write_active_snapshot();
                        continue;
                    }
                    RevalidateOutcome::InboxUnavailable(err) => {
                        eprintln!(
                            "kernel: deferring {} on {} until inbox storage is valid: {err}",
                            spooled.event.id, addr
                        );
                        let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                        {
                            let mut guard = self.state.lock().expect("queue lock poisoned");
                            guard.in_flight_files.remove(&spooled.path);
                            guard
                                .delivery_retry_at
                                .insert(spooled.path.clone(), retry_at);
                        }
                        self.write_active_snapshot();
                        continue;
                    }
                }
                let turn_started_ms = now_ms();
                // Prune any stale cancel marker written BEFORE this turn started so late cancels
                // from an earlier finished turn never poison a brand-new turn.
                prune_stale_cancel_marker(&self.layout.cancel_marker_path(&addr), turn_started_ms);
                {
                    let mut guard = self.state.lock().expect("queue lock poisoned");
                    let preview: String = spooled.event.text.chars().take(160).collect();
                    let queued = guard.queues.get(&addr).map_or(0, VecDeque::len);
                    guard.running.insert(
                        addr.clone(),
                        ActiveTurn {
                            addr: addr.clone(),
                            sender: spooled.event.sender.clone(),
                            trust: spooled.event.trust,
                            kind: spooled.event.kind,
                            started_ms: turn_started_ms,
                            queued,
                            prompt_preview: preview,
                        },
                    );
                }
                self.write_active_snapshot();
                // Promotion admission guard (K3 + R8-03):
                // 1) While Layer 0 (`cook boot`) still has `pending_verify == true` (or metadata is
                //    symlinked/unreadable), defer matching promotion occurrences.
                // 2) After `boot` persists a durable occurrence binding (`promote-<hash>.expected.json`),
                //    check EVERY candidate filename carrying that occurrence ID: reject conflicting
                //    alternate-filename copies into `.uncertain/` WITHOUT poisoning the genuine
                //    occurrence's scope tombstone. Keep the binding on disk until TTL pruning so
                //    even post-delivery competing spoofs (including `Message` events) are blocked.
                let mut promotion_blocked = false;
                if let Some(reason) = self.pending_promotion_hold_reason(&spooled) {
                    eprintln!(
                        "kernel: deferring {} on {} ({reason})",
                        spooled.event.id, addr
                    );
                    let retry_at = now_ms().saturating_add(250);
                    let mut guard = self.state.lock().expect("queue lock poisoned");
                    guard
                        .delivery_retry_at
                        .insert(spooled.path.clone(), retry_at);
                    promotion_blocked = true;
                } else {
                    match self.check_promotion_binding(&spooled.event) {
                        PromotionBindingCheck::NotBound | PromotionBindingCheck::Matched => {}
                        PromotionBindingCheck::Conflicting(reason) => {
                            eprintln!(
                                "kernel: quarantining conflicting promotion file {} for {} without blocking genuine continuation ({reason})",
                                spooled.path.display(),
                                spooled.event.id
                            );
                            if let Err(err) = self
                                .inbox
                                .quarantine_uncertain_verified(self.layout.root(), &spooled)
                            {
                                eprintln!(
                                    "kernel: failed quarantining conflicting promotion file {}: {err}",
                                    spooled.path.display()
                                );
                                let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                                let mut guard = self.state.lock().expect("queue lock poisoned");
                                guard
                                    .delivery_retry_at
                                    .insert(spooled.path.clone(), retry_at);
                            }
                            promotion_blocked = true;
                        }
                        PromotionBindingCheck::StorageUnavailable(err) => {
                            eprintln!(
                                "kernel: deferring {} on {} until promotion binding storage is accessible: {err}",
                                spooled.event.id, addr
                            );
                            let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                            let mut guard = self.state.lock().expect("queue lock poisoned");
                            guard
                                .delivery_retry_at
                                .insert(spooled.path.clone(), retry_at);
                            promotion_blocked = true;
                        }
                    }
                }
                if !promotion_blocked {
                    // Durable per-scope uncertain tombstone check (R7-01): once an event scope has
                    // entered uncertain quarantine, EVERY duplicate inbox file and delayed
                    // redelivery for that logical event stays held without execution until
                    // explicit operator recovery clears the tombstone.
                    match self.lookup_uncertain_tombstone(&spooled.event) {
                        UncertainLookup::Present(prev_reason) => {
                            self.quarantine_uncertain_event(
                                &spooled,
                                &format!("scope already quarantined as uncertain: {prev_reason}"),
                            );
                        }
                        UncertainLookup::StorageUnavailable(err) => {
                            eprintln!(
                                "kernel: deferring {} on {} until durable prepared storage is accessible: {err}",
                                spooled.event.id, addr
                            );
                            let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                            let mut guard = self.state.lock().expect("queue lock poisoned");
                            guard
                                .delivery_retry_at
                                .insert(spooled.path.clone(), retry_at);
                        }
                        UncertainLookup::Absent => {
                            // Unified ownership state machine: check prepared delivery state BEFORE admission,
                            // never follow symlinked files or storage dirs, treat corrupt/unreadable prepared
                            // state as uncertain, keep `.inflight` alive across pending delivery retries,
                            // verify inbox retirement before clearing `.inflight`, and hold post-admission
                            // panics in `.uncertain/` rather than replaying side effects.
                            match self.lookup_prepared(&spooled.event) {
                                PreparedLookup::Valid {
                                    mut delivery,
                                    persisted_on_disk,
                                } => {
                                    if delivery.state == "published" {
                                        let durable = if persisted_on_disk {
                                            true
                                        } else {
                                            self.save_prepared(&spooled.event, &delivery).is_ok()
                                        };
                                        let _ = self.retire_owned_event(&spooled, durable);
                                    } else {
                                        match self.publish_prepared(&spooled.event, &mut delivery) {
                                            Ok(receipt_persisted) => {
                                                let _ = self.retire_owned_event(
                                                    &spooled,
                                                    receipt_persisted,
                                                );
                                            }
                                            Err(retry_at_ms) => {
                                                // Keep `.inflight` claim alive while the inbox event remains
                                                // pending delivery retry so deleting the pending JSON cannot
                                                // erase execution ownership and trigger a duplicate run.
                                                let mut guard =
                                                    self.state.lock().expect("queue lock poisoned");
                                                guard
                                                    .delivery_retry_at
                                                    .insert(spooled.path.clone(), retry_at_ms);
                                            }
                                        }
                                    }
                                }
                                PreparedLookup::CorruptOrInvalid(reason) => {
                                    self.quarantine_uncertain_event(
                                        &spooled,
                                        &format!("corrupt or invalid prepared delivery: {reason}"),
                                    );
                                }
                                PreparedLookup::StorageUnavailable(err) => {
                                    eprintln!(
                                        "kernel: deferring {} on {} until durable prepared storage is accessible: {err}",
                                        spooled.event.id, addr
                                    );
                                    let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                                    let mut guard = self.state.lock().expect("queue lock poisoned");
                                    guard
                                        .delivery_retry_at
                                        .insert(spooled.path.clone(), retry_at);
                                }
                                PreparedLookup::Missing => {
                                    match self.claim_execution_durable(&spooled.event, None) {
                                        ExecutionClaim::UncertainPriorAttempt => {
                                            self.quarantine_uncertain_event(
                                                &spooled,
                                                "prior attempt stopped with uncertain delivery state",
                                            );
                                        }
                                        ExecutionClaim::StorageUnavailable(err) => {
                                            eprintln!(
                                                "kernel: deferring execution of {} on {} until durable prepared storage is writable: {err}",
                                                spooled.event.id, addr
                                            );
                                            let retry_at =
                                                now_ms().saturating_add(delivery_backoff_ms(1));
                                            let mut guard =
                                                self.state.lock().expect("queue lock poisoned");
                                            guard
                                                .delivery_retry_at
                                                .insert(spooled.path.clone(), retry_at);
                                        }
                                        ExecutionClaim::Claimed => {
                                            let attempt = self.inbox.record_attempt(&spooled.path);
                                            if attempt > MAX_EVENT_ATTEMPTS {
                                                eprintln!(
                                                    "kernel: quarantining poison event {} on {} after {} attempts",
                                                    spooled.event.id,
                                                    addr,
                                                    attempt - 1
                                                );
                                                self.inbox.quarantine_poison(&spooled.path);
                                                self.clear_inflight_claim(&spooled.event);
                                                if spooled.event.kind == EventKind::Message
                                                    && !spooled.event.ambient
                                                {
                                                    let _ = self.deliver_failure_notice(
                                                        &spooled.event,
                                                        "(event quarantined after repeated crashes/interruptions; check kernel logs)",
                                                        None,
                                                        None,
                                                    );
                                                }
                                            } else {
                                                let claimed_steers: Arc<Mutex<Vec<SpooledEvent>>> =
                                                    Arc::new(Mutex::new(Vec::new()));
                                                let res = std::panic::catch_unwind(
                                                    std::panic::AssertUnwindSafe(|| {
                                                        self.process_one(
                                                            &spooled,
                                                            turn_started_ms,
                                                            attempt,
                                                            &claimed_steers,
                                                        )
                                                    }),
                                                );
                                                match res {
                                                    Ok(DeliveryOutcome::Done {
                                                        receipt_persisted,
                                                    }) => {
                                                        let _ = self.retire_owned_event(
                                                            &spooled,
                                                            receipt_persisted,
                                                        );
                                                    }
                                                    Ok(DeliveryOutcome::PendingRetry) => {
                                                        // Keep `.inflight` claim alive until the inbox event
                                                        // is durably delivered and retired so missing pending
                                                        // JSON after restart can never permit root replay.
                                                        let retry_at = now_ms()
                                                            .saturating_add(delivery_backoff_ms(1));
                                                        let mut guard = self
                                                            .state
                                                            .lock()
                                                            .expect("queue lock poisoned");
                                                        guard
                                                            .delivery_retry_at
                                                            .insert(spooled.path.clone(), retry_at);
                                                    }
                                                    Err(payload) => {
                                                        let panic_msg = payload
                                                            .downcast_ref::<&str>()
                                                            .copied()
                                                            .or_else(|| {
                                                                payload
                                                                    .downcast_ref::<String>()
                                                                    .map(String::as_str)
                                                            })
                                                            .unwrap_or("unknown panic");
                                                        eprintln!(
                                                            "kernel: turn worker panicked after admission on {} (event {}): {panic_msg}",
                                                            addr, spooled.event.id
                                                        );
                                                        let remaining_steers = std::mem::take(
                                                            &mut *claimed_steers.lock().expect(
                                                                "steered events lock poisoned",
                                                            ),
                                                        );
                                                        if !remaining_steers.is_empty() {
                                                            let count = remaining_steers.len();
                                                            let steer_reason = format!(
                                                                "parent turn {} panicked: {panic_msg}",
                                                                spooled.event.id
                                                            );
                                                            self.resolve_claimed_steers(
                                                                remaining_steers,
                                                                count,
                                                                SteerAppliedDisposition::QuarantineUncertain {
                                                                    reason: &steer_reason,
                                                                },
                                                            );
                                                        }
                                                        self.quarantine_uncertain_event(
                                                            &spooled,
                                                            &format!(
                                                                "turn worker panicked: {panic_msg}"
                                                            ),
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                {
                    let mut guard = self.state.lock().expect("queue lock poisoned");
                    guard.running.remove(&addr);
                    guard.in_flight_files.remove(&spooled.path);
                    // Fair rotation under saturation: yield slot round-robin at turn boundary if
                    // another address is waiting so a busy address never starves peers.
                    if guard.accepting
                        && guard.active.len() >= self.max_concurrent
                        && !guard.waiting.is_empty()
                        && guard.queues.get(&addr).is_some_and(|q| !q.is_empty())
                    {
                        if let Some(next_addr) = guard.waiting.pop_front() {
                            if guard.queues.get(&next_addr).is_some_and(|q| !q.is_empty()) {
                                guard.active.remove(&addr);
                                guard.waiting.push_back(addr);
                                guard.active.insert(next_addr.clone());
                                addr = next_addr;
                            }
                        }
                    }
                }
                self.write_active_snapshot();
            }
        }
    }

    fn poll_turn_interrupt(
        self: &Arc<Self>,
        root_event_id: &str,
        addr: &Address,
        turn_started_ms: u64,
        session_id: Option<&str>,
        policy: SteerPolicy,
        steered_events: &Mutex<Vec<SpooledEvent>>,
    ) -> Option<TurnInterrupt> {
        let cancel_path = self.layout.cancel_marker_path(addr);
        if consume_fresh_cancel_marker(&cancel_path, turn_started_ms) {
            return Some(TurnInterrupt::Cancel);
        }
        if policy == SteerPolicy::CancelOnly {
            return None;
        }
        // Pull any freshly spooled inbox files so an urgent owner steer arrives mid-turn.
        self.enqueue_new_inbox_files();
        let steered = loop {
            let candidate = {
                let mut guard = self.state.lock().expect("queue lock poisoned");
                if !guard.accepting {
                    return None;
                }
                let steer_idx = guard.queues.get(addr).and_then(|q| {
                    for (idx, sp) in q.iter().enumerate() {
                        // Never allow a message queued *after* an explicit `/reset` to steer
                        // into the pre-reset session.
                        if is_reset_command(&sp.event.text) {
                            return None;
                        }
                        // Never allow a pending promotion conflict, bound promotion mismatch,
                        // quarantined uncertain event, already-computed/published delivery retry,
                        // corrupt prepared state, or active claim to be exposed as a live steer.
                        if self.pending_promotion_hold_reason(sp).is_some()
                            || !matches!(
                                self.check_promotion_binding(&sp.event),
                                PromotionBindingCheck::NotBound
                            )
                            || !matches!(
                                self.lookup_uncertain_tombstone(&sp.event),
                                UncertainLookup::Absent
                            )
                            || !matches!(self.lookup_prepared(&sp.event), PreparedLookup::Missing)
                            || self.has_inflight_claim(&sp.event)
                        {
                            continue;
                        }
                        if is_steerable_event(&sp.event) {
                            return Some(idx);
                        }
                    }
                    None
                });
                if let Some(idx) = steer_idx {
                    guard.queues.get_mut(addr).and_then(|q| q.remove(idx))
                } else {
                    None
                }
            }?;
            match self
                .inbox
                .revalidate_spooled(self.layout.root(), &candidate)
            {
                RevalidateOutcome::Unchanged => {
                    // Re-check promotion guard, binding, and uncertain tombstone right before durable claim.
                    if self.pending_promotion_hold_reason(&candidate).is_some()
                        || !matches!(
                            self.check_promotion_binding(&candidate.event),
                            PromotionBindingCheck::NotBound
                        )
                        || !matches!(
                            self.lookup_uncertain_tombstone(&candidate.event),
                            UncertainLookup::Absent
                        )
                    {
                        let mut guard = self.state.lock().expect("queue lock poisoned");
                        guard
                            .queues
                            .entry(addr.clone())
                            .or_default()
                            .push_front(candidate);
                        return None;
                    }
                    break candidate;
                }
                RevalidateOutcome::Retracted => {
                    let mut guard = self.state.lock().expect("queue lock poisoned");
                    guard.in_flight_files.remove(&candidate.path);
                    guard.delivery_retry_at.remove(&candidate.path);
                    continue;
                }
                RevalidateOutcome::ChangedOrReplaced => {
                    {
                        let mut guard = self.state.lock().expect("queue lock poisoned");
                        guard.in_flight_files.remove(&candidate.path);
                        guard.delivery_retry_at.remove(&candidate.path);
                    }
                    let _ = self.enqueue_new_inbox_files();
                    continue;
                }
                RevalidateOutcome::InboxUnavailable(_) => {
                    let mut guard = self.state.lock().expect("queue lock poisoned");
                    guard
                        .queues
                        .entry(addr.clone())
                        .or_default()
                        .push_front(candidate);
                    return None;
                }
            }
        };
        // Durably claim ownership of the selected steer BEFORE exposing it to any model step.
        // If prepared storage is unavailable or a claim already exists, put it back in the queue
        // so the main worker loop handles deferral/quarantine cleanly without silent replay.
        match self.claim_execution_durable(&steered.event, Some(root_event_id)) {
            ExecutionClaim::Claimed => {}
            ExecutionClaim::UncertainPriorAttempt | ExecutionClaim::StorageUnavailable(_) => {
                let mut guard = self.state.lock().expect("queue lock poisoned");
                guard
                    .queues
                    .entry(addr.clone())
                    .or_default()
                    .push_front(steered);
                return None;
            }
        }
        let sender_label = match steered.event.trust {
            Some(tier) => format!("{} ({})", steered.event.sender, tier.as_str()),
            None => steered.event.sender.clone(),
        };
        let steer_prompt = format!(
            "[live steer from {sender_label} on {} at {}]\n{}",
            steered.event.addr,
            iso_utc(steered.event.ts_ms),
            steered.event.text
        );
        if let Err(err) = self.event_log.append(NewMemoryEntry {
            addr: &steered.event.addr,
            direction: LogDirection::In,
            kind: steered.event.kind,
            sender: &steered.event.sender,
            trust: steered.event.trust,
            event_id: Some(steered.event.id.as_str()),
            session_id,
            model: None,
            op: None,
            text: &steered.event.text,
            ts_ms: steered.event.ts_ms,
        }) {
            eprintln!("kernel: failed appending steered memory log: {err}");
        }
        steered_events
            .lock()
            .expect("steered events lock poisoned")
            .push(steered);
        self.write_active_snapshot();
        Some(TurnInterrupt::Steer(steer_prompt))
    }

    fn prepared_scope_key(event: &Event) -> String {
        let kind_tag = match event.kind {
            EventKind::Message => "msg",
            EventKind::Signal => "sig",
        };
        fnv1a_hex(&format!("{}|{kind_tag}|{}", event.addr, event.id))
    }

    fn event_payload_hash(event: &Event) -> String {
        event_payload_hash(event)
    }

    /// Check durable promotion occurrence binding persisted by `cook boot` (`promote-<hash>.expected.json`)
    /// so conflicting alternate filenames carrying the same occurrence ID cannot execute ahead of
    /// the genuine continuation signal (R8-03).
    fn check_promotion_binding(&self, event: &Event) -> PromotionBindingCheck {
        if let Err(err) =
            verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)
        {
            return PromotionBindingCheck::StorageUnavailable(err.to_string());
        }
        let path = self.layout.promote_binding_path(&event.id);
        let raw = match read_regular_file_nofollow(&path) {
            Ok(None) => return PromotionBindingCheck::NotBound,
            Ok(Some(raw)) => raw,
            Err(err) => {
                return PromotionBindingCheck::StorageUnavailable(format!(
                    "reading promotion binding {}: {err}",
                    path.display()
                ));
            }
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return PromotionBindingCheck::Conflicting(format!(
                "corrupt promotion binding {}",
                path.display()
            ));
        };
        let expected_addr = val.get("addr").and_then(Value::as_str);
        let expected_hash = val.get("payload_hash").and_then(Value::as_str);
        if event.kind == EventKind::Signal
            && event.sender == "promote"
            && expected_addr == Some(event.addr.as_str())
            && expected_hash == Some(Self::event_payload_hash(event).as_str())
        {
            PromotionBindingCheck::Matched
        } else {
            PromotionBindingCheck::Conflicting(format!(
                "event {} on {} does not match verified promotion binding",
                event.id, event.addr
            ))
        }
    }

    /// Return `Some(reason)` if `spooled` matches the occurrence key of an unverified promotion in
    /// `state/last-promote.json` (`pending_verify == true`), or if promotion metadata itself is
    /// symlinked/unreadable while the event looks like a promotion signal/keyed promotion entry.
    fn pending_promotion_hold_reason(&self, spooled: &SpooledEvent) -> Option<String> {
        let event = &spooled.event;
        let meta_path = self.layout.promote_meta_path();
        let state_parent = meta_path.parent().unwrap_or_else(|| self.layout.root());
        let looks_like_promotion = event.sender == "promote"
            || event.id.starts_with("prom-")
            || spooled
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("key-prom-"));
        if let Err(err) = verify_owned_dir_no_symlink(self.layout.root(), state_parent, true) {
            return looks_like_promotion
                .then(|| format!("unverified/symlinked promotion state dir: {err}"));
        }
        let raw = match read_regular_file_nofollow(&meta_path) {
            Ok(None) => return None,
            Ok(Some(raw)) => raw,
            Err(err) => {
                return looks_like_promotion
                    .then(|| format!("unreadable or symlinked promotion metadata: {err}"));
            }
        };
        let meta = match serde_json::from_str::<PromoteMeta>(&raw) {
            Ok(m) => m,
            Err(err) => {
                return looks_like_promotion.then(|| format!("corrupt promotion metadata: {err}"));
            }
        };
        if !meta.pending_verify {
            return None;
        }
        let occ_key = meta.occurrence_key();
        if event.id != occ_key {
            return None;
        }
        let matches_expected = event.kind == EventKind::Signal
            && event.addr == meta.notify_addr
            && event.sender == "promote"
            && meta
                .expected_continuation_text()
                .as_deref()
                .is_some_and(|exp| exp.trim() == event.text.trim());
        if matches_expected {
            Some("awaiting Layer 0 promotion verification completion".to_string())
        } else {
            Some("conflicting payload for pending promotion occurrence".to_string())
        }
    }

    fn prepared_reply_path(&self, event: &Event) -> PathBuf {
        self.layout
            .prepared_dir()
            .join(format!("{}.json", Self::prepared_scope_key(event)))
    }

    fn uncertain_tombstone_path(&self, event: &Event) -> PathBuf {
        self.layout.prepared_dir().join(format!(
            "{}.uncertain.json",
            Self::prepared_scope_key(event)
        ))
    }

    fn legacy_prepared_reply_path(&self, event_id: &str) -> PathBuf {
        self.layout
            .prepared_dir()
            .join(format!("{}.json", fnv1a_hex(event_id)))
    }

    fn inflight_claim_path(&self, event: &Event) -> PathBuf {
        self.layout
            .prepared_dir()
            .join(format!("{}.inflight", Self::prepared_scope_key(event)))
    }

    fn lookup_uncertain_tombstone(&self, event: &Event) -> UncertainLookup {
        if let Err(err) =
            verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)
        {
            return UncertainLookup::StorageUnavailable(err.to_string());
        }
        let path = self.uncertain_tombstone_path(event);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => UncertainLookup::Absent,
            Err(err) => {
                UncertainLookup::StorageUnavailable(format!("inspecting {}: {err}", path.display()))
            }
            Ok(meta) if !meta.file_type().is_file() => UncertainLookup::Present(format!(
                "non-regular uncertain tombstone at {}",
                path.display()
            )),
            Ok(_) => match read_regular_file_nofollow(&path) {
                Ok(None) => UncertainLookup::Absent,
                Ok(Some(raw)) => {
                    let reason = serde_json::from_str::<Value>(&raw)
                        .ok()
                        .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_else(|| "prior uncertain quarantine".to_string());
                    UncertainLookup::Present(reason)
                }
                Err(err) => UncertainLookup::Present(format!(
                    "unreadable uncertain tombstone at {}: {err}",
                    path.display()
                )),
            },
        }
    }

    fn write_uncertain_tombstone(&self, event: &Event, reason: &str) -> crate::error::Result<()> {
        verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)?;
        let path = self.uncertain_tombstone_path(event);
        let kind_tag = match event.kind {
            EventKind::Message => "msg",
            EventKind::Signal => "sig",
        };
        let payload = json!({
            "addr": event.addr.as_str(),
            "kind": kind_tag,
            "event_id": event.id,
            "reason": reason,
            "ts_ms": now_ms(),
        });
        write_json_atomic(&path, &payload)
    }

    fn has_inflight_claim(&self, event: &Event) -> bool {
        fs::symlink_metadata(self.inflight_claim_path(event)).is_ok()
    }

    fn clear_inflight_claim(&self, event: &Event) {
        let _ = fs::remove_file(self.inflight_claim_path(event));
    }

    /// Retire an owned event durably: verify the inbox directory identity and unlink the inbox
    /// file FIRST, then clear `.inflight` ONLY when `receipt_persisted` is true (either a durable
    /// published receipt is on disk or this non-side-effecting exit needs no receipt). If a
    /// published receipt write failed, retain `.inflight` so a restart + redelivery never replays
    /// the completed work (R8-02).
    fn retire_owned_event(&self, spooled: &SpooledEvent, receipt_persisted: bool) -> bool {
        match self.inbox.try_complete_verified(spooled) {
            Ok(CompleteOutcome::Removed | CompleteOutcome::AlreadyGoneSameDir) => {
                if receipt_persisted {
                    self.clear_inflight_claim(&spooled.event);
                    true
                } else {
                    eprintln!(
                        "kernel: retired inbox file {} for {} without durable published receipt (retaining .inflight claim)",
                        spooled.path.display(),
                        spooled.event.id
                    );
                    false
                }
            }
            Err(err) => {
                eprintln!(
                    "kernel: failed retiring inbox file {} for {} (retaining .inflight claim): {err}",
                    spooled.path.display(),
                    spooled.event.id
                );
                false
            }
        }
    }

    /// Persist a durable per-scope uncertain tombstone FIRST, move the inbox file into verified
    /// non-symlink `state/inbox/.uncertain/`, clear `.inflight` ONLY after both succeed, and
    /// notify the owner without clobbering any forensic files in `state/prepared/`.
    fn quarantine_uncertain_event(&self, spooled: &SpooledEvent, reason: &str) {
        let event = &spooled.event;
        eprintln!(
            "kernel: holding uncertain event {} on {} in state/inbox/.uncertain/ without automatic replay ({reason})",
            event.id, event.addr
        );
        // Step 1: Durably persist the scoped uncertain tombstone BEFORE moving the file or
        // clearing `.inflight` so duplicate inbox copies and delayed redeliveries for this scope
        // (both root turns and live steers) remain blocked across restarts until explicit recovery.
        let tombstone_ok = match self.lookup_uncertain_tombstone(event) {
            UncertainLookup::Present(_) => true,
            UncertainLookup::Absent => match self.write_uncertain_tombstone(event, reason) {
                Ok(()) => true,
                Err(err) => {
                    eprintln!(
                        "kernel: failed writing uncertain tombstone for {} (retaining .inflight claim): {err}",
                        event.id
                    );
                    false
                }
            },
            UncertainLookup::StorageUnavailable(err) => {
                eprintln!(
                    "kernel: prepared storage unavailable while quarantining {} (retaining .inflight claim): {err}",
                    event.id
                );
                false
            }
        };
        if !tombstone_ok {
            let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
            let mut guard = self.state.lock().expect("queue lock poisoned");
            guard
                .delivery_retry_at
                .insert(spooled.path.clone(), retry_at);
            return;
        }
        // Step 2: Move the exact inbox file into verified non-symlink `state/inbox/.uncertain/`.
        match self
            .inbox
            .quarantine_uncertain_verified(self.layout.root(), spooled)
        {
            Ok(CompleteOutcome::Removed | CompleteOutcome::AlreadyGoneSameDir) => {
                self.clear_inflight_claim(event);
            }
            Err(err) => {
                eprintln!(
                    "kernel: failed quarantining uncertain event {} into verified .uncertain dir (retaining .inflight claim): {err}",
                    event.id
                );
                let retry_at = now_ms().saturating_add(delivery_backoff_ms(1));
                let mut guard = self.state.lock().expect("queue lock poisoned");
                guard
                    .delivery_retry_at
                    .insert(spooled.path.clone(), retry_at);
                return;
            }
        }
        let notice = format!(
            "(event {} quarantined in state/inbox/.uncertain/ without automatic replay: {reason})",
            event.id
        );
        self.log_outbound(event, None, None, &notice);
        if event.kind == EventKind::Message && !event.ambient {
            let out = Outbound {
                id: next_id("out"),
                addr: event.addr.clone(),
                text: notice,
                ts_ms: now_ms(),
                reply_to_bot: event.from_bot,
                stream_id: None,
                partial: false,
                recipient_id: event.sender_id.clone(),
                progress: None,
                in_reply_to: Some(event.id.clone()),
                disposition: Some("failed".to_string()),
            };
            let push_res = if out.addr.is_system() {
                let path = self.threads.last_reply_path(&out.addr);
                write_private_atomic(&path, format!("{}\n", out.text).as_bytes())
            } else {
                self.outbox.push_idempotent(&out).map(|_| ())
            };
            if let Err(err) = push_res {
                eprintln!(
                    "kernel: failed delivering uncertain-quarantine notice for {} on {}: {err}",
                    event.id, event.addr
                );
            }
        }
    }

    /// Resolve all durably claimed live steers from one turn attempt under a single ownership rule:
    /// applied steers (`idx < applied_count`) either retire with the winning turn or quarantine as
    /// uncertain; unapplied steers (`idx >= applied_count`, positively rolled back) clear their
    /// claim and stay in `state/inbox/` to execute standalone next.
    fn resolve_claimed_steers(
        &self,
        steers: Vec<SpooledEvent>,
        applied_count: usize,
        disposition: SteerAppliedDisposition<'_>,
    ) -> Vec<(String, String)> {
        let mut applied_notes = Vec::new();
        let mut release_paths = Vec::with_capacity(steers.len());
        for (idx, sp) in steers.into_iter().enumerate() {
            release_paths.push(sp.path.clone());
            if idx < applied_count {
                match disposition {
                    SteerAppliedDisposition::Retire { parent_event_id } => {
                        // Persist a durable payload-bound published receipt for the applied live
                        // steer BEFORE clearing `.inflight` so duplicate steer files and delayed
                        // redeliveries (in-process or after restart) never replay standalone (R8-01).
                        let ts = now_ms();
                        let steer_receipt = PreparedDelivery {
                            addr: sp.event.addr.clone(),
                            event_id: sp.event.id.clone(),
                            payload_hash: Some(Self::event_payload_hash(&sp.event)),
                            state: "published".to_string(),
                            delivery_attempts: 1,
                            next_retry_ms: 0,
                            updated_ms: ts,
                            outbox_file: None,
                            outbound: Outbound {
                                id: format!("steer-consumed-{}", sp.event.id),
                                addr: sp.event.addr.clone(),
                                text: format!(
                                    "(applied as live steer during turn {parent_event_id})"
                                ),
                                ts_ms: ts,
                                reply_to_bot: sp.event.from_bot,
                                stream_id: None,
                                partial: false,
                                recipient_id: sp.event.sender_id.clone(),
                                progress: None,
                                in_reply_to: Some(sp.event.id.clone()),
                                disposition: Some("suppressed".to_string()),
                            },
                        };
                        let receipt_persisted = match self.save_prepared(&sp.event, &steer_receipt)
                        {
                            Ok(()) => true,
                            Err(err) => {
                                eprintln!(
                                    "kernel: failed persisting consumed receipt for applied steer {} on {} (retaining .inflight claim): {err}",
                                    sp.event.id, sp.event.addr
                                );
                                self.record_unpersisted_published(&sp.event, &steer_receipt);
                                false
                            }
                        };
                        self.retire_owned_event(&sp, receipt_persisted);
                        applied_notes.push((sp.event.id, sp.event.text));
                    }
                    SteerAppliedDisposition::QuarantineUncertain { reason } => {
                        self.quarantine_uncertain_event(&sp, reason);
                    }
                }
            } else {
                self.clear_inflight_claim(&sp.event);
            }
        }
        if !release_paths.is_empty() {
            let mut guard = self.state.lock().expect("queue lock poisoned");
            for path in release_paths {
                guard.in_flight_files.remove(&path);
            }
        }
        applied_notes
    }

    fn claim_execution_durable(
        &self,
        event: &Event,
        parent_event_id: Option<&str>,
    ) -> ExecutionClaim {
        match self.lookup_uncertain_tombstone(event) {
            UncertainLookup::Present(_) => return ExecutionClaim::UncertainPriorAttempt,
            UncertainLookup::StorageUnavailable(err) => {
                return ExecutionClaim::StorageUnavailable(err);
            }
            UncertainLookup::Absent => {}
        }
        let path = self.inflight_claim_path(event);
        if fs::symlink_metadata(&path).is_ok() {
            return ExecutionClaim::UncertainPriorAttempt;
        }
        let claim = match parent_event_id {
            Some(parent) => json!({
                "addr": event.addr.as_str(),
                "event_id": event.id,
                "parent_event_id": parent,
                "started_ms": now_ms(),
            }),
            None => json!({
                "addr": event.addr.as_str(),
                "event_id": event.id,
                "started_ms": now_ms(),
            }),
        };
        match write_json_atomic(&path, &claim) {
            Ok(()) => ExecutionClaim::Claimed,
            Err(err) => ExecutionClaim::StorageUnavailable(err.to_string()),
        }
    }

    fn inspect_prepared_path(path: &Path, event: &Event, is_legacy: bool) -> PreparedDiskCheck {
        // Distinguish inaccessible parent storage (e.g. `state/prepared` replaced by a file ->
        // ENOTDIR or EACCES on parent -> defer without execution) from existing corrupt/symlink
        // evidence at `path` (hold in `.uncertain/` without replay).
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return PreparedDiskCheck::Missing;
            }
            Err(err) => {
                return PreparedDiskCheck::StorageUnavailable(format!(
                    "inspecting {}: {err}",
                    path.display()
                ));
            }
            Ok(meta) if !meta.file_type().is_file() => {
                return PreparedDiskCheck::CorruptOrInvalid(format!(
                    "expected regular file: {}",
                    path.display()
                ));
            }
            Ok(_) => {}
        }
        let raw = match read_regular_file_nofollow(path) {
            Ok(None) => return PreparedDiskCheck::Missing,
            Ok(Some(raw)) => raw,
            Err(err) => return PreparedDiskCheck::CorruptOrInvalid(err.to_string()),
        };
        if let Ok(prep) = serde_json::from_str::<PreparedDelivery>(&raw) {
            let state_ok = matches!(prep.state.as_str(), "pending" | "published");
            let payload_ok = payload_hash_matches(prep.payload_hash.as_deref(), event);
            if state_ok
                && payload_ok
                && prep.addr == event.addr
                && prep.outbound.addr == event.addr
                && prep.event_id == event.id
                && prep.outbound.in_reply_to.as_deref() == Some(event.id.as_str())
            {
                return PreparedDiskCheck::Valid(Box::new(prep));
            }
            if is_legacy && prep.addr != event.addr {
                return PreparedDiskCheck::Missing;
            }
            return PreparedDiskCheck::CorruptOrInvalid(format!(
                "prepared delivery {} has mismatched or missing payload binding, identity, or state",
                path.display()
            ));
        }
        PreparedDiskCheck::CorruptOrInvalid(format!(
            "unparsable prepared delivery JSON at {}",
            path.display()
        ))
    }

    fn inspect_prepared_on_disk(&self, event: &Event) -> PreparedDiskCheck {
        if let Err(err) =
            verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)
        {
            return PreparedDiskCheck::StorageUnavailable(err.to_string());
        }
        Self::inspect_prepared_path(&self.prepared_reply_path(event), event, false)
    }

    fn lookup_prepared(&self, event: &Event) -> PreparedLookup {
        let scoped_disk = self.inspect_prepared_on_disk(event);
        let key = Self::prepared_scope_key(event);
        if let Some(mem) = self
            .pending_prepared_mem
            .lock()
            .expect("prepared mem lock poisoned")
            .get(&key)
            .cloned()
        {
            let payload_ok = payload_hash_matches(mem.payload_hash.as_deref(), event);
            if mem.addr == event.addr && mem.event_id == event.id {
                if payload_ok {
                    return PreparedLookup::Valid {
                        delivery: Box::new(mem),
                        persisted_on_disk: matches!(scoped_disk, PreparedDiskCheck::Valid(_)),
                    };
                }
                return PreparedLookup::CorruptOrInvalid(format!(
                    "in-memory prepared delivery for {} on {} has mismatched payload binding",
                    event.id, event.addr
                ));
            }
        }
        match scoped_disk {
            PreparedDiskCheck::Valid(prep) => PreparedLookup::Valid {
                delivery: prep,
                persisted_on_disk: true,
            },
            PreparedDiskCheck::CorruptOrInvalid(reason) => PreparedLookup::CorruptOrInvalid(reason),
            PreparedDiskCheck::StorageUnavailable(err) => PreparedLookup::StorageUnavailable(err),
            PreparedDiskCheck::Missing => {
                // Check durable per-scope consumption ledger (`consumed.jsonl`) so high-volume
                // traffic that prunes the 256-file full-reply cache can never erase consumption
                // ownership within the 7-day retention window (R9-01).
                match self.lookup_consumed_ledger(event) {
                    PreparedLookup::Missing => {}
                    other => return other,
                }
                let legacy = self.legacy_prepared_reply_path(&event.id);
                if legacy == self.prepared_reply_path(event) {
                    return PreparedLookup::Missing;
                }
                match Self::inspect_prepared_path(&legacy, event, true) {
                    PreparedDiskCheck::Valid(prep) => PreparedLookup::Valid {
                        delivery: prep,
                        persisted_on_disk: true,
                    },
                    PreparedDiskCheck::CorruptOrInvalid(reason) => {
                        PreparedLookup::CorruptOrInvalid(reason)
                    }
                    PreparedDiskCheck::StorageUnavailable(err) => {
                        PreparedLookup::StorageUnavailable(err)
                    }
                    PreparedDiskCheck::Missing => PreparedLookup::Missing,
                }
            }
        }
    }

    fn inspect_ledger_marker(layout: &Layout) -> crate::error::Result<bool> {
        let marker = layout.consumed_ledger_marker_path();
        match fs::symlink_metadata(&marker) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(Error::io(
                format!("inspecting consumed ledger marker {}", marker.display()),
                err,
            )),
            Ok(meta) if !meta.file_type().is_file() => Err(Error::invalid_input(format!(
                "consumed ledger marker {} must be a regular file",
                marker.display()
            ))),
            Ok(_) => Ok(true),
        }
    }

    fn persist_ledger_marker(layout: &Layout) -> crate::error::Result<()> {
        verify_owned_dir_no_symlink(layout.root(), &layout.prepared_dir(), false)?;
        if Self::inspect_ledger_marker(layout)? {
            return Ok(());
        }
        write_private_atomic(&layout.consumed_ledger_marker_path(), b"v1\n")
    }

    fn load_consumed_ledger(
        layout: &Layout,
    ) -> crate::error::Result<(Option<FileIdentity>, HashMap<String, ConsumedScopeRecord>)> {
        verify_owned_dir_no_symlink(layout.root(), &layout.prepared_dir(), false)?;
        let marker_present = Self::inspect_ledger_marker(layout)?;
        let path = layout.consumed_ledger_path();
        let meta = match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if marker_present {
                    return Err(Error::msg(format!(
                        "consumed ledger {} absent while initialization marker is present",
                        path.display()
                    )));
                }
                return Ok((None, HashMap::new()));
            }
            Err(err) => {
                let _ = Self::persist_ledger_marker(layout);
                return Err(Error::io(
                    format!("inspecting consumed ledger {}", path.display()),
                    err,
                ));
            }
            Ok(meta) if !meta.file_type().is_file() => {
                let _ = Self::persist_ledger_marker(layout);
                return Err(Error::invalid_input(format!(
                    "consumed ledger {} must be a regular file",
                    path.display()
                )));
            }
            Ok(meta) => meta,
        };
        let file_id = FileIdentity::from_meta(&meta);
        let raw = match read_regular_file_nofollow(&path) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                let _ = Self::persist_ledger_marker(layout);
                return Err(Error::msg(format!(
                    "consumed ledger {} vanished while loading",
                    path.display()
                )));
            }
            Err(err) => {
                let _ = Self::persist_ledger_marker(layout);
                return Err(err);
            }
        };
        let cutoff = now_ms().saturating_sub(CONSUMED_LEDGER_TTL_MS);
        let mut map = HashMap::new();
        for (idx, line) in raw.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let rec: ConsumedScopeRecord = serde_json::from_str(trimmed).map_err(|e| {
                let _ = Self::persist_ledger_marker(layout);
                Error::json(
                    format!(
                        "parsing consumed ledger {} line {}",
                        path.display(),
                        idx + 1
                    ),
                    e,
                )
            })?;
            if rec.ts_ms >= cutoff {
                map.insert(rec.scope.clone(), rec);
            }
        }
        Self::persist_ledger_marker(layout)?;
        Ok((Some(file_id), map))
    }

    fn ensure_consumed_ledger_loaded_locked(
        &self,
        guard: &mut ConsumedLedgerState,
    ) -> crate::error::Result<()> {
        if let Err(err) =
            verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)
        {
            if guard.needs_recovery || guard.file_id.is_some() {
                guard.loaded = false;
                guard.needs_recovery = true;
            }
            return Err(err);
        }
        let marker_present = match Self::inspect_ledger_marker(&self.layout) {
            Ok(present) => present,
            Err(err) => {
                guard.loaded = false;
                guard.needs_recovery = true;
                return Err(err);
            }
        };
        let path = self.layout.consumed_ledger_path();
        let disk_file_id = match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Distinguish a genuinely new instance (`!needs_recovery && file_id.is_none() && !marker_present`)
                // from an active repair gap after a prior initialization or read failure (including
                // across graceful `cook ctl reload` / kernel restarts): hold affected admissions
                // until a regular `consumed.jsonl` returns and parses (R11-01/R12-01).
                if guard.needs_recovery || guard.file_id.is_some() || marker_present {
                    guard.loaded = false;
                    guard.needs_recovery = true;
                    return Err(Error::msg(format!(
                        "consumed ledger {} absent while awaiting recovery",
                        path.display()
                    )));
                }
                None
            }
            Err(err) => {
                let _ = Self::persist_ledger_marker(&self.layout);
                guard.loaded = false;
                guard.needs_recovery = true;
                return Err(Error::io(
                    format!("inspecting consumed ledger {}", path.display()),
                    err,
                ));
            }
            Ok(meta) if !meta.file_type().is_file() => {
                let _ = Self::persist_ledger_marker(&self.layout);
                guard.loaded = false;
                guard.needs_recovery = true;
                return Err(Error::invalid_input(format!(
                    "consumed ledger {} must be a regular file",
                    path.display()
                )));
            }
            Ok(meta) => Some(FileIdentity::from_meta(&meta)),
        };
        let identity_changed = disk_file_id.is_some() && disk_file_id != guard.file_id;
        if !guard.loaded || identity_changed {
            match Self::load_consumed_ledger(&self.layout) {
                Ok((loaded_id, disk_entries)) => {
                    if (guard.needs_recovery || marker_present) && loaded_id.is_none() {
                        guard.loaded = false;
                        guard.needs_recovery = true;
                        return Err(Error::msg(format!(
                            "consumed ledger {} vanished before recovery load completed",
                            path.display()
                        )));
                    }
                    for (scope, rec) in disk_entries {
                        guard
                            .entries
                            .entry(scope)
                            .and_modify(|existing| {
                                if rec.ts_ms > existing.ts_ms {
                                    *existing = rec.clone();
                                }
                            })
                            .or_insert(rec);
                    }
                    guard.file_id = loaded_id;
                    guard.loaded = true;
                    guard.needs_recovery = false;
                }
                Err(err) => {
                    guard.loaded = false;
                    guard.needs_recovery = true;
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn lookup_consumed_ledger(&self, event: &Event) -> PreparedLookup {
        let key = Self::prepared_scope_key(event);
        let rec_opt = {
            let mut guard = self
                .consumed_scopes
                .lock()
                .expect("consumed scopes lock poisoned");
            if let Err(err) = self.ensure_consumed_ledger_loaded_locked(&mut guard) {
                return PreparedLookup::StorageUnavailable(err.to_string());
            }
            guard.entries.get(&key).cloned()
        };
        let Some(rec) = rec_opt else {
            return PreparedLookup::Missing;
        };
        let cutoff = now_ms().saturating_sub(CONSUMED_LEDGER_TTL_MS);
        if rec.ts_ms < cutoff {
            return PreparedLookup::Missing;
        }
        if rec.addr != event.addr || rec.event_id != event.id {
            return PreparedLookup::CorruptOrInvalid(format!(
                "consumed ledger scope {} identity mismatch for {} on {}",
                key, event.id, event.addr
            ));
        }
        if !payload_hash_matches(Some(&rec.payload_hash), event) {
            return PreparedLookup::CorruptOrInvalid(format!(
                "consumed ledger payload hash mismatch for {} on {}",
                event.id, event.addr
            ));
        }
        PreparedLookup::Valid {
            delivery: Box::new(PreparedDelivery {
                addr: event.addr.clone(),
                event_id: event.id.clone(),
                payload_hash: Some(rec.payload_hash),
                state: "published".to_string(),
                delivery_attempts: 1,
                next_retry_ms: 0,
                updated_ms: rec.ts_ms,
                outbox_file: None,
                outbound: Outbound {
                    id: format!("consumed-{}", event.id),
                    addr: event.addr.clone(),
                    text: String::new(),
                    ts_ms: rec.ts_ms,
                    reply_to_bot: event.from_bot,
                    stream_id: None,
                    partial: false,
                    recipient_id: event.sender_id.clone(),
                    progress: None,
                    in_reply_to: Some(event.id.clone()),
                    disposition: Some("suppressed".to_string()),
                },
            }),
            persisted_on_disk: true,
        }
    }

    fn append_consumed_record(&self, rec: ConsumedScopeRecord) -> crate::error::Result<()> {
        let mut guard = self
            .consumed_scopes
            .lock()
            .expect("consumed scopes lock poisoned");
        self.ensure_consumed_ledger_loaded_locked(&mut guard)?;
        if let Some(existing) = guard.entries.get(&rec.scope) {
            if existing.addr == rec.addr
                && existing.event_id == rec.event_id
                && existing.payload_hash == rec.payload_hash
                && existing.ts_ms >= rec.ts_ms
            {
                return Ok(());
            }
        }

        let path = self.layout.consumed_ledger_path();
        let mut line = serde_json::to_string(&rec)
            .map_err(|e| Error::json("serializing consumed scope record", e))?;
        line.push('\n');

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut fh = opts
            .open(&path)
            .map_err(|e| Error::io(format!("opening consumed ledger {}", path.display()), e))?;
        fh.write_all(line.as_bytes())
            .map_err(|e| Error::io(format!("appending consumed ledger {}", path.display()), e))?;
        fh.sync_all()
            .map_err(|e| Error::io(format!("syncing consumed ledger {}", path.display()), e))?;
        if let Ok(meta) = fh.metadata() {
            guard.file_id = Some(FileIdentity::from_meta(&meta));
        }
        drop(fh);
        Self::persist_ledger_marker(&self.layout)?;

        guard.entries.insert(rec.scope.clone(), rec);
        guard.appends_since_compact = guard.appends_since_compact.saturating_add(1);
        // Periodic compaction strips ONLY strictly expired records (> CONSUMED_LEDGER_TTL_MS);
        // unexpired consumption records are NEVER evicted by count (R10-03).
        if guard.appends_since_compact >= CONSUMED_LEDGER_COMPACT_EVERY {
            guard.appends_since_compact = 0;
            let cutoff = now_ms().saturating_sub(CONSUMED_LEDGER_TTL_MS);
            let before = guard.entries.len();
            guard.entries.retain(|_, v| v.ts_ms >= cutoff);
            if guard.entries.len() < before {
                let mut compact = String::new();
                for v in guard.entries.values() {
                    if let Ok(s) = serde_json::to_string(v) {
                        compact.push_str(&s);
                        compact.push('\n');
                    }
                }
                if write_private_atomic(&path, compact.as_bytes()).is_ok() {
                    if let Ok(meta) = fs::symlink_metadata(&path) {
                        if meta.file_type().is_file() {
                            guard.file_id = Some(FileIdentity::from_meta(&meta));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn append_consumed_ledger(
        &self,
        event: &Event,
        payload_hash: String,
        ts_ms: u64,
    ) -> crate::error::Result<()> {
        self.append_consumed_record(ConsumedScopeRecord {
            scope: Self::prepared_scope_key(event),
            addr: event.addr.clone(),
            event_id: event.id.clone(),
            payload_hash,
            ts_ms,
        })
    }

    /// Migrate any pre-upgrade unexpired published `state/prepared/<scope>.json` receipt into
    /// `consumed.jsonl` before startup work or pruning (R10-01). Returns `true` ONLY when the
    /// receipt is durably represented in `consumed.jsonl` (or already past the 7-day window).
    fn ensure_published_receipt_in_ledger(
        &self,
        path: &Path,
        prep: &PreparedDelivery,
        ledger_cutoff: u64,
    ) -> bool {
        if prep.updated_ms < ledger_cutoff {
            return true;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let Some(scope) = fname.strip_suffix(".json") else {
            return false;
        };
        let Some(payload_hash) = prep.payload_hash.as_deref().filter(|h| !h.is_empty()) else {
            return false;
        };
        self.append_consumed_record(ConsumedScopeRecord {
            scope: scope.to_string(),
            addr: prep.addr.clone(),
            event_id: prep.event_id.clone(),
            payload_hash: payload_hash.to_string(),
            ts_ms: prep.updated_ms,
        })
        .is_ok()
    }

    fn migrate_existing_published_receipts(&self) {
        if verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)
            .is_err()
        {
            return;
        }
        let Ok(entries) = fs::read_dir(self.layout.prepared_dir()) else {
            return;
        };
        let ledger_cutoff = now_ms().saturating_sub(CONSUMED_LEDGER_TTL_MS);
        for de in entries.flatten() {
            let p = de.path();
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !fname.ends_with(".json")
                || fname.ends_with(".uncertain.json")
                || fname.ends_with(".expected.json")
            {
                continue;
            }
            let Ok(Some(raw)) = read_regular_file_nofollow(&p) else {
                continue;
            };
            if let Ok(prep) = serde_json::from_str::<PreparedDelivery>(&raw) {
                if prep.state == "published" && prep.updated_ms >= ledger_cutoff {
                    let _ = self.ensure_published_receipt_in_ledger(&p, &prep, ledger_cutoff);
                }
            }
        }
    }

    fn save_prepared(&self, event: &Event, prep: &PreparedDelivery) -> crate::error::Result<()> {
        let key = Self::prepared_scope_key(event);
        {
            let mut mem = self
                .pending_prepared_mem
                .lock()
                .expect("prepared mem lock poisoned");
            if mem.len() >= MAX_PUBLISHED_RECEIPTS {
                let cutoff = now_ms().saturating_sub(PUBLISHED_RECEIPT_TTL_MS);
                mem.retain(|_, v| v.state != "published" || v.updated_ms >= cutoff);
                if mem.len() >= MAX_PUBLISHED_RECEIPTS {
                    let mut published_keys: Vec<(u64, String)> = mem
                        .iter()
                        .filter(|(_, v)| v.state == "published")
                        .map(|(k, v)| (v.updated_ms, k.clone()))
                        .collect();
                    published_keys.sort_by_key(|(ts, _)| *ts);
                    let drop_n = (mem.len() + 1).saturating_sub(MAX_PUBLISHED_RECEIPTS);
                    for (_, old_k) in published_keys.into_iter().take(drop_n) {
                        mem.remove(&old_k);
                    }
                }
            }
            mem.insert(key, prep.clone());
        }
        verify_owned_dir_no_symlink(self.layout.root(), &self.layout.prepared_dir(), false)?;
        let path = self.prepared_reply_path(event);
        write_json_atomic(&path, prep)?;
        if prep.state == "published" {
            let hash = prep
                .payload_hash
                .clone()
                .unwrap_or_else(|| Self::event_payload_hash(event));
            self.append_consumed_ledger(event, hash, prep.updated_ms)?;
            self.unpersisted_published
                .lock()
                .expect("unpersisted published lock poisoned")
                .remove(&Self::prepared_scope_key(event));
            self.prune_old_receipts();
        }
        Ok(())
    }

    fn prune_old_receipts(&self) {
        let dir = self.layout.prepared_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let now = now_ms();
        let cutoff = now.saturating_sub(PUBLISHED_RECEIPT_TTL_MS);
        let ledger_cutoff = now.saturating_sub(CONSUMED_LEDGER_TTL_MS);
        let mut published_files: Vec<(u64, PathBuf, PreparedDelivery)> = Vec::new();
        for de in entries.flatten() {
            let p = de.path();
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !fname.ends_with(".json") || fname.ends_with(".uncertain.json") {
                continue;
            }
            if fname.ends_with(".expected.json") {
                if let Ok(Some(raw)) = read_regular_file_nofollow(&p) {
                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                        if val
                            .get("ts_ms")
                            .and_then(Value::as_u64)
                            .is_some_and(|ts| ts < ledger_cutoff)
                        {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
                continue;
            }
            let Ok(Some(raw)) = read_regular_file_nofollow(&p) else {
                continue;
            };
            if let Ok(prep) = serde_json::from_str::<PreparedDelivery>(&raw) {
                if prep.state == "published" {
                    if prep.updated_ms < cutoff {
                        if self.ensure_published_receipt_in_ledger(&p, &prep, ledger_cutoff) {
                            let _ = fs::remove_file(&p);
                        }
                    } else {
                        published_files.push((prep.updated_ms, p, prep));
                    }
                }
            }
        }
        if published_files.len() > MAX_PUBLISHED_RECEIPTS {
            published_files.sort_by_key(|(ts, _, _)| *ts);
            let excess = published_files.len() - MAX_PUBLISHED_RECEIPTS;
            for (_, p, prep) in published_files.into_iter().take(excess) {
                // Never delete an unexpired published receipt unless it is durably in `consumed.jsonl` (R10-01).
                if self.ensure_published_receipt_in_ledger(&p, &prep, ledger_cutoff) {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    fn publish_prepared(
        &self,
        event: &Event,
        prep: &mut PreparedDelivery,
    ) -> std::result::Result<bool, u64> {
        let now = now_ms();
        let publish_res: crate::error::Result<Option<String>> = if prep.outbound.addr.is_system() {
            let path = self.threads.last_reply_path(&prep.outbound.addr);
            write_private_atomic(&path, format!("{}\n", prep.outbound.text).as_bytes()).map(|()| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
            })
        } else {
            self.outbox.push_idempotent(&prep.outbound).map(|out_path| {
                out_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
            })
        };
        match publish_res {
            Ok(out_file) => {
                prep.state = "published".to_string();
                prep.payload_hash = Some(Self::event_payload_hash(event));
                prep.updated_ms = now;
                prep.next_retry_ms = 0;
                prep.outbox_file = out_file;
                let receipt_persisted = match self.save_prepared(event, prep) {
                    Ok(()) => true,
                    Err(err) => {
                        eprintln!(
                            "kernel: published reply for {} but failed saving receipt: {err}",
                            event.addr
                        );
                        self.record_unpersisted_published(event, prep);
                        false
                    }
                };
                let legacy = self.legacy_prepared_reply_path(&event.id);
                if legacy != self.prepared_reply_path(event) {
                    let same_addr = read_regular_file_nofollow(&legacy)
                        .ok()
                        .flatten()
                        .and_then(|raw| {
                            serde_json::from_str::<PreparedDelivery>(&raw)
                                .ok()
                                .map(|p| p.addr == event.addr)
                                .or_else(|| {
                                    serde_json::from_str::<Outbound>(&raw)
                                        .ok()
                                        .map(|o| o.addr == event.addr)
                                })
                        })
                        .unwrap_or(false);
                    if same_addr {
                        let _ = fs::remove_file(legacy);
                    }
                }
                Ok(receipt_persisted)
            }
            Err(err) => {
                prep.delivery_attempts = prep.delivery_attempts.saturating_add(1);
                let retry_at = now.saturating_add(delivery_backoff_ms(prep.delivery_attempts));
                prep.next_retry_ms = retry_at;
                prep.updated_ms = now;
                let _ = self.save_prepared(event, prep);
                eprintln!(
                    "kernel: delivery attempt {} of prepared reply for {} failed: {err}",
                    prep.delivery_attempts, event.addr
                );
                Err(retry_at)
            }
        }
    }

    fn process_one(
        self: &Arc<Self>,
        spooled: &SpooledEvent,
        turn_started_ms: u64,
        attempt: u32,
        steered_events: &Arc<Mutex<Vec<SpooledEvent>>>,
    ) -> DeliveryOutcome {
        let event = &spooled.event;
        let existing = match self.threads.load(&event.addr) {
            Ok(rec) => rec,
            Err(err) => {
                let notice = format!(
                    "(thread state unavailable: {err}. No engine was started. Repair the thread and retry.)"
                );
                eprintln!("kernel: failed loading thread {}: {err}", event.addr);
                self.log_outbound(event, None, None, &notice);
                if event.kind == EventKind::Message && !event.ambient {
                    return self.deliver_failure_notice(event, &notice, None, None);
                }
                return DeliveryOutcome::Done {
                    receipt_persisted: true,
                };
            }
        };
        let initial_revision = existing.as_ref().map_or(0, |r| r.revision);
        let thread_cfg = existing.as_ref().and_then(|r| r.config.as_deref());
        let is_heartbeat = event.kind == EventKind::Signal && event.sender == "heartbeat";
        let stateless_heartbeat = is_heartbeat
            && self
                .layout
                .resolve_env(&["COOK_HEARTBEAT_STATELESS"])
                .as_deref()
                .is_none_or(|v| {
                    !matches!(
                        v.trim().to_ascii_lowercase().as_str(),
                        "0" | "false" | "no" | "off"
                    )
                });
        let is_ephemeral =
            stateless_heartbeat || thread_cfg.and_then(|c| c.ephemeral).unwrap_or(false);
        let turn_engine = match self.engines.resolve_primary(thread_cfg) {
            Ok(eng) => eng,
            Err(err) => {
                let existing_sid = existing.as_ref().and_then(|r| r.session_id.as_deref());
                let _ = self.event_log.append(NewMemoryEntry {
                    addr: &event.addr,
                    direction: LogDirection::In,
                    kind: event.kind,
                    sender: &event.sender,
                    trust: event.trust,
                    event_id: Some(event.id.as_str()),
                    session_id: existing_sid,
                    model: None,
                    op: None,
                    text: &event.text,
                    ts_ms: event.ts_ms,
                });
                if event.kind == EventKind::Message
                    && !event.ambient
                    && is_reset_command(&event.text)
                {
                    return self.handle_reset_command(event, existing_sid);
                }
                let msg = format!(
                    "(thread configuration error: {err} — inspect or clear with `cook ctl session config {}`)",
                    event.addr
                );
                eprintln!("kernel: invalid thread config on {}: {err}", event.addr);
                self.log_outbound(event, existing_sid, None, &msg);
                if event.kind == EventKind::Message && !event.ambient {
                    return self.deliver_failure_notice(event, &msg, None, None);
                }
                return DeliveryOutcome::Done {
                    receipt_persisted: true,
                };
            }
        };
        let primary_info = overlay_engine_info(turn_engine.info(), thread_cfg, EngineRole::Primary);
        let current_engine_name = primary_info
            .get("engine")
            .and_then(Value::as_str)
            .map(str::to_string);
        let engine_mismatch = existing
            .as_ref()
            .and_then(|r| r.engine.as_deref())
            .zip(current_engine_name.as_deref())
            .is_some_and(|(prev, cur)| prev != cur);
        let session_id = if engine_mismatch || is_ephemeral {
            None
        } else {
            existing.as_ref().and_then(|r| r.session_id.as_deref())
        };
        let prev_prompt_hash = if is_ephemeral {
            None
        } else {
            existing.as_ref().and_then(|r| r.prompt_hash)
        };
        let inbound_seq = match self.event_log.append(NewMemoryEntry {
            addr: &event.addr,
            direction: LogDirection::In,
            kind: event.kind,
            sender: &event.sender,
            trust: event.trust,
            event_id: Some(event.id.as_str()),
            session_id,
            model: None,
            op: None,
            text: &event.text,
            ts_ms: event.ts_ms,
        }) {
            Ok(seq) => Some(seq),
            Err(err) => {
                eprintln!("kernel: failed appending inbound memory log: {err}");
                None
            }
        };
        if event.kind == EventKind::Message && !event.ambient && is_reset_command(&event.text) {
            return self.handle_reset_command(event, session_id);
        }
        let prompt_need = if session_id.is_none()
            || session_id.is_some_and(|sid| turn_engine.session_needs_system(sid))
        {
            SystemPromptNeed::Required
        } else {
            SystemPromptNeed::OnlyIfChanged
        };
        let workdir = thread_cfg
            .and_then(|c| c.workdir.clone())
            .unwrap_or_else(|| resolve_turn_workdir(&self.layout));
        if workdir == self.layout.workspace_dir() && !workdir.is_dir() {
            let _ = create_private_dirs(&workdir);
        }
        let include_continuity =
            session_id.is_none() && !is_ephemeral && event.kind == EventKind::Message;
        let (system, mut prompt, prompt_hash) = self.build_turn_prompts_for_engine(
            turn_engine.as_ref(),
            EngineRole::Primary,
            thread_cfg,
            event,
            prompt_need,
            prev_prompt_hash,
            &workdir,
            attempt,
            include_continuity,
            inbound_seq,
        );
        if !is_ephemeral {
            if let Some(catchup) = existing
                .as_ref()
                .and_then(|r| r.fallback_catchup.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                prompt = format!(
                    "[harness: intervening 1-hop fallback turn(s) completed while primary session was paused]\n{catchup}\n\n{prompt}"
                );
            }
        }
        let base_env = vec![
            ("COOK_ROOT".into(), self.layout.root().display().to_string()),
            ("COOK_WORKDIR".into(), workdir.display().to_string()),
            ("COOK_ADDR".into(), event.addr.to_string()),
            ("COOK_EVENT_ID".into(), event.id.clone()),
            ("COOK_BIN".into(), self.current_exe.clone()),
            ("PATH".into(), self.path_with_shim.clone()),
        ];
        let mut env = base_env.clone();
        apply_thread_config_env(thread_cfg, EngineRole::Primary, &mut env);
        if is_ephemeral {
            set_env_var(&mut env, "COOK_EPHEMERAL_SESSION", "1");
        }
        if is_heartbeat {
            Self::apply_heartbeat_overrides(
                &self.layout,
                &event.addr,
                &primary_info,
                thread_cfg,
                &mut env,
            );
        }
        struct StreamState {
            started: Instant,
            last_text_emit: Option<Instant>,
            last_progress_emit: Option<Instant>,
            latest_progress: Option<TurnProgress>,
        }
        let stream_id = next_id("str");
        let stream_emitted = AtomicBool::new(false);
        let stream_state = Mutex::new(StreamState {
            started: Instant::now(),
            last_text_emit: None,
            last_progress_emit: None,
            latest_progress: None,
        });
        const MAX_PARTIAL_PREVIEW_BYTES: usize = 32 * 1024;
        let stream_cb = |cumulative: &str| {
            let now = Instant::now();
            // Fast-path throttle check BEFORE scanning/allocating on large cumulative deltas.
            // Advance the check timestamp even when content is hidden/silent so long hidden
            // thinking streams never rescan O(N^2) text on every delta chunk.
            {
                let mut guard = stream_state.lock().expect("stream state lock poisoned");
                let due = match guard.last_text_emit {
                    None => now.duration_since(guard.started) >= STREAM_INITIAL_DELAY,
                    Some(prev) => now.duration_since(prev) >= STREAM_UPDATE_INTERVAL,
                };
                if !due {
                    return;
                }
                guard.last_text_emit = Some(now);
            }
            let visible = strip_think_blocks(cumulative);
            let trimmed = visible.trim();
            if trimmed.chars().take(STREAM_MIN_CHARS).count() < STREAM_MIN_CHARS
                || is_silent_for_event(event, trimmed)
            {
                return;
            }
            let progress_snap = stream_state
                .lock()
                .expect("stream state lock poisoned")
                .latest_progress
                .clone();
            let preview = if trimmed.len() > MAX_PARTIAL_PREVIEW_BYTES {
                let mut end = MAX_PARTIAL_PREVIEW_BYTES;
                while end > 0 && !trimmed.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &trimmed[..end])
            } else {
                trimmed.to_string()
            };
            stream_emitted.store(true, Ordering::Relaxed);
            let _ = self.outbox.push(&Outbound {
                id: next_id("out"),
                addr: event.addr.clone(),
                text: preview,
                ts_ms: now_ms(),
                reply_to_bot: event.from_bot,
                stream_id: Some(stream_id.clone()),
                partial: true,
                recipient_id: event.sender_id.clone(),
                progress: progress_snap,
                in_reply_to: Some(event.id.clone()),
                disposition: None,
            });
        };
        let progress_cb = |progress: &TurnProgress| {
            if progress.is_empty() {
                return;
            }
            let now = Instant::now();
            let should_emit = {
                let mut guard = stream_state.lock().expect("stream state lock poisoned");
                guard.latest_progress = Some(progress.clone());
                match guard.last_progress_emit {
                    None if now.duration_since(guard.started) >= PROGRESS_INITIAL_DELAY
                        || progress.tasks.len() >= 2 =>
                    {
                        guard.last_progress_emit = Some(now);
                        true
                    }
                    Some(prev) if now.duration_since(prev) >= PROGRESS_UPDATE_INTERVAL => {
                        guard.last_progress_emit = Some(now);
                        true
                    }
                    _ => false,
                }
            };
            if should_emit {
                stream_emitted.store(true, Ordering::Relaxed);
                let _ = self.outbox.push(&Outbound {
                    id: next_id("out"),
                    addr: event.addr.clone(),
                    text: String::new(),
                    ts_ms: now_ms(),
                    reply_to_bot: event.from_bot,
                    stream_id: Some(stream_id.clone()),
                    partial: true,
                    recipient_id: event.sender_id.clone(),
                    progress: Some(progress.clone()),
                    in_reply_to: Some(event.id.clone()),
                    disposition: None,
                });
            }
        };
        let can_stream = !event.addr.is_system()
            && !event.ambient
            && event.kind == EventKind::Message
            && thread_cfg.and_then(|c| c.stream).unwrap_or(true);
        // Never steer a real human message into a background Signal or ambient turn (whose prompt
        // encourages NO_UPDATE/SILENCE and has streaming disabled); let the signal finish and run
        // the queued human message as its own first-class interactive turn.
        let base_steer_policy =
            if turn_engine.supports_steer() && event.kind == EventKind::Message && !event.ambient {
                SteerPolicy::Allow
            } else {
                SteerPolicy::CancelOnly
            };
        let interrupt_cb = |mask: InterruptMask| {
            let effective = match (base_steer_policy, mask) {
                (SteerPolicy::Allow, InterruptMask::CancelOrSteer) => SteerPolicy::Allow,
                _ => SteerPolicy::CancelOnly,
            };
            self.poll_turn_interrupt(
                &event.id,
                &event.addr,
                turn_started_ms,
                session_id,
                effective,
                steered_events,
            )
        };
        let req = TurnRequest {
            system: system.as_deref(),
            prompt: &prompt,
            session_id,
            workdir: &workdir,
            env: &env,
            on_delta: can_stream.then_some(&stream_cb as crate::engine::StreamCallback<'_>),
            on_progress: can_stream.then_some(&progress_cb as ProgressCallback<'_>),
            poll_interrupt: Some(&interrupt_cb as crate::engine::InterruptCallback<'_>),
        };

        let turn_started = Instant::now();
        let mut outcome = turn_engine.run_turn(&req);
        // Native engines handle retries safely inside their step loop without re-executing tools.
        // A subprocess can be retried only after an explicit preflight rejection.
        let mut external_turn = !turn_engine.supports_steer();
        if external_turn {
            let mut active_sys = system.clone();
            let mut active_prompt = prompt.clone();
            let mut active_sid: Option<String> = session_id.map(str::to_string);
            if active_sid.is_some()
                && outcome
                    .as_ref()
                    .err()
                    .is_some_and(is_unresumable_session_error)
            {
                eprintln!(
                    "kernel: stale/unresumable CLI session on {}; retrying fresh session",
                    event.addr
                );
                let (fresh_sys, mut fresh_prompt, _) = self.build_turn_prompts_for_engine(
                    turn_engine.as_ref(),
                    EngineRole::Primary,
                    thread_cfg,
                    event,
                    SystemPromptNeed::Required,
                    None,
                    &workdir,
                    attempt,
                    event.kind == EventKind::Message && !is_ephemeral,
                    inbound_seq,
                );
                fresh_prompt = format!(
                    "[harness: previous CLI session was unavailable in this workdir; started a fresh session — query `cook ctl memory` if prior thread context is needed]\n{fresh_prompt}"
                );
                active_sys = fresh_sys;
                active_prompt = fresh_prompt;
                active_sid = None;
                let fresh_req = TurnRequest {
                    system: active_sys.as_deref(),
                    prompt: &active_prompt,
                    session_id: active_sid.as_deref(),
                    ..req
                };
                outcome = turn_engine.run_turn(&fresh_req);
            }
            if let Err(ref err) = outcome {
                if is_transient_rate_limit(err) {
                    eprintln!(
                        "kernel: transient rate limit on {}; retrying once after 3s",
                        event.addr
                    );
                    let wait_until = Instant::now() + Duration::from_secs(3);
                    let mut cancelled = false;
                    while Instant::now() < wait_until {
                        if consume_fresh_cancel_marker(
                            &self.layout.cancel_marker_path(&event.addr),
                            turn_started_ms,
                        ) {
                            cancelled = true;
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                    if cancelled {
                        outcome = Err(Error::cancelled("turn cancelled during rate-limit backoff"));
                    } else {
                        let retry_req = TurnRequest {
                            system: active_sys.as_deref(),
                            prompt: &active_prompt,
                            session_id: active_sid.as_deref(),
                            ..req
                        };
                        outcome = turn_engine.run_turn(&retry_req);
                    }
                }
            }
        }
        let mut used_fallback = false;
        if let Some(fallback) = self.engines.resolve_fallback(thread_cfg) {
            let failover_reason = outcome
                .as_ref()
                .err()
                .filter(|err| is_failover_eligible(err))
                .map(ToString::to_string);
            if let Some(reason) = failover_reason {
                let fb_info =
                    overlay_engine_info(fallback.info(), thread_cfg, EngineRole::Fallback);
                let fb_name = fb_info
                    .get("engine")
                    .and_then(Value::as_str)
                    .unwrap_or("fallback");
                let short_reason: String = reason.chars().take(160).collect();
                eprintln!(
                    "kernel: primary engine unavailable on {} ({short_reason}); running 1-hop fallback ({fb_name})",
                    event.addr
                );
                let (fb_sys, mut fb_prompt, _) = self.build_turn_prompts_for_engine(
                    fallback.as_ref(),
                    EngineRole::Fallback,
                    thread_cfg,
                    event,
                    SystemPromptNeed::Required,
                    None,
                    &workdir,
                    attempt,
                    event.kind == EventKind::Message && !is_ephemeral,
                    inbound_seq,
                );
                fb_prompt = format!(
                    "[harness: primary engine unavailable ({short_reason}); running 1-hop fallback — query `cook ctl memory` if prior thread context is needed]\n{fb_prompt}"
                );
                let mut fb_env = base_env.clone();
                apply_thread_config_env(thread_cfg, EngineRole::Fallback, &mut fb_env);
                set_env_var(&mut fb_env, "COOK_EPHEMERAL_SESSION", "1");
                if is_heartbeat {
                    Self::apply_heartbeat_overrides(
                        &self.layout,
                        &event.addr,
                        &fb_info,
                        thread_cfg,
                        &mut fb_env,
                    );
                }
                // Release any unapplied steers buffered by the failed primary attempt back to inbox
                // (clearing their durable claims) BEFORE running fallback with its own steer buffer.
                let primary_failed_steers = std::mem::take(
                    &mut *steered_events.lock().expect("steered events lock poisoned"),
                );
                if !primary_failed_steers.is_empty() {
                    self.resolve_claimed_steers(
                        primary_failed_steers,
                        0,
                        SteerAppliedDisposition::Retire {
                            parent_event_id: &event.id,
                        },
                    );
                }
                let fb_steer_policy = if fallback.supports_steer()
                    && event.kind == EventKind::Message
                    && !event.ambient
                {
                    SteerPolicy::Allow
                } else {
                    SteerPolicy::CancelOnly
                };
                let fb_interrupt_cb = |mask: InterruptMask| {
                    let effective = match (fb_steer_policy, mask) {
                        (SteerPolicy::Allow, InterruptMask::CancelOrSteer) => SteerPolicy::Allow,
                        _ => SteerPolicy::CancelOnly,
                    };
                    self.poll_turn_interrupt(
                        &event.id,
                        &event.addr,
                        turn_started_ms,
                        None,
                        effective,
                        steered_events,
                    )
                };
                let fb_req = TurnRequest {
                    system: fb_sys.as_deref(),
                    prompt: &fb_prompt,
                    session_id: None,
                    workdir: &workdir,
                    env: &fb_env,
                    on_delta: can_stream.then_some(&stream_cb as crate::engine::StreamCallback<'_>),
                    on_progress: can_stream.then_some(&progress_cb as ProgressCallback<'_>),
                    poll_interrupt: Some(&fb_interrupt_cb as crate::engine::InterruptCallback<'_>),
                };
                external_turn = !fallback.supports_steer();
                outcome = fallback.run_turn(&fb_req);
                used_fallback = true;
            }
        }
        if external_turn
            && event.kind == EventKind::Message
            && !event.ambient
            && outcome.as_ref().is_ok_and(|turn| {
                turn.outcome == TurnOutcome::Completed
                    && strip_think_blocks(&turn.response).trim().is_empty()
            })
        {
            outcome = Err(Error::msg("plugin returned an empty reply").with_side_effects());
        }
        let turn_duration_ms =
            u64::try_from(turn_started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let consumed_steers =
            std::mem::take(&mut *steered_events.lock().expect("steered events lock poisoned"));

        let engine_name = current_engine_name;
        let used_stream_id = stream_emitted.load(Ordering::Relaxed).then_some(stream_id);
        let mut final_progress = stream_state
            .lock()
            .expect("stream state lock poisoned")
            .latest_progress
            .take()
            .filter(|p| !p.is_empty());
        match outcome {
            Ok(turn) => {
                // Retire only steered inbox files actually applied by the winning attempt; release
                // unapplied steers cleanly back to inbox by clearing their durable `.inflight` claims.
                let applied_count = match turn.applied_steers {
                    Some(n) => n.min(consumed_steers.len()),
                    None if turn.outcome == TurnOutcome::Completed => consumed_steers.len(),
                    None => 0,
                };
                let applied_steer_notes = self.resolve_claimed_steers(
                    consumed_steers,
                    applied_count,
                    SteerAppliedDisposition::Retire {
                        parent_event_id: &event.id,
                    },
                );

                let completed_ms = now_ms();
                let (logged_sid, logged_model) = if stateless_heartbeat {
                    // Stateless heartbeat turns never overwrite or pollute the user's DM thread state.
                    (None, turn.served_model.clone())
                } else {
                    // Re-read thread record before saving: if the turn or operator mutated the session
                    // mid-turn (`ctl session compact|reset|fork`), preserve their newer session_id.
                    let latest = match self.threads.load(&event.addr) {
                        Ok(record) => record,
                        Err(err) => {
                            return self.report_thread_save_failure(
                                event,
                                &turn.response,
                                err,
                                used_stream_id,
                                final_progress,
                            );
                        }
                    };
                    let mutated_mid_turn = latest
                        .as_ref()
                        .is_some_and(|r| r.revision > initial_revision);
                    let prev_usage = if mutated_mid_turn {
                        latest.as_ref().and_then(|r| r.usage.as_ref())
                    } else {
                        existing.as_ref().and_then(|r| r.usage.as_ref())
                    };
                    let merged_usage = turn
                        .usage
                        .as_ref()
                        .map(|u| merge_thread_usage(prev_usage, u, turn_duration_ms))
                        .or_else(|| prev_usage.cloned());
                    let (saved_sid, saved_rev, saved_model, saved_engine, saved_prompt_hash) =
                        if mutated_mid_turn {
                            let lr = latest.as_ref();
                            (
                                lr.and_then(|r| r.session_id.clone()),
                                lr.map_or(initial_revision, |r| r.revision),
                                turn.served_model
                                    .clone()
                                    .or_else(|| lr.and_then(|r| r.last_model.clone())),
                                lr.and_then(|r| r.engine.clone()).or(engine_name),
                                if used_fallback {
                                    lr.and_then(|r| r.prompt_hash)
                                } else {
                                    Some(prompt_hash)
                                },
                            )
                        } else if used_fallback {
                            // Never clobber primary session_id/engine on 1-hop failover so primary
                            // resumes seamlessly once its quota/auth recovers.
                            (
                                existing.as_ref().and_then(|r| r.session_id.clone()),
                                initial_revision,
                                turn.served_model.clone().or_else(|| {
                                    existing.as_ref().and_then(|r| r.last_model.clone())
                                }),
                                existing
                                    .as_ref()
                                    .and_then(|r| r.engine.clone())
                                    .or(engine_name),
                                existing.as_ref().and_then(|r| r.prompt_hash),
                            )
                        } else if is_ephemeral {
                            (
                                None,
                                initial_revision,
                                turn.served_model.clone().or_else(|| {
                                    existing.as_ref().and_then(|r| r.last_model.clone())
                                }),
                                engine_name,
                                None,
                            )
                        } else {
                            (
                                turn.session_id.or_else(|| {
                                    existing.as_ref().and_then(|r| r.session_id.clone())
                                }),
                                initial_revision,
                                turn.served_model.clone().or_else(|| {
                                    existing.as_ref().and_then(|r| r.last_model.clone())
                                }),
                                engine_name,
                                Some(prompt_hash),
                            )
                        };
                    let next_fallback_catchup = if used_fallback && saved_sid.is_some() {
                        let prev_catchup = if mutated_mid_turn {
                            latest.as_ref().and_then(|r| r.fallback_catchup.as_deref())
                        } else {
                            existing
                                .as_ref()
                                .and_then(|r| r.fallback_catchup.as_deref())
                        };
                        let reply_preview =
                            truncate_chars(strip_think_blocks(&turn.response).trim(), 500);
                        let (entry, entry_omitted) = format_fallback_catchup_entry(
                            &event.id,
                            &event.text,
                            &applied_steer_notes,
                            turn.outcome.as_str(),
                            &reply_preview,
                            FALLBACK_CATCHUP_MAX_CHARS,
                        );
                        Some(append_fallback_catchup(
                            prev_catchup,
                            &entry,
                            entry_omitted,
                            FALLBACK_CATCHUP_MAX_CHARS,
                        ))
                    } else if used_fallback {
                        existing.as_ref().and_then(|r| r.fallback_catchup.clone())
                    } else {
                        None
                    };
                    let mut record = ThreadRecord {
                        addr: event.addr.clone(),
                        session_id: saved_sid,
                        last_model: saved_model,
                        updated_ms: completed_ms,
                        usage: merged_usage,
                        revision: saved_rev,
                        engine: saved_engine,
                        // Commit prompt_hash only after a successful primary turn so failed turns never hide edits.
                        prompt_hash: saved_prompt_hash,
                        fallback_catchup: next_fallback_catchup,
                        // Preserved atomically from on-disk state inside `save_turn_if_revision`.
                        config: None,
                    };
                    match self.threads.save_turn_if_revision(&mut record, saved_rev) {
                        Ok(true) => {}
                        Ok(false) => {
                            eprintln!(
                                "kernel: skipped stale thread save for {} (expected rev {saved_rev})",
                                event.addr
                            );
                        }
                        Err(err) => {
                            return self.report_thread_save_failure(
                                event,
                                &turn.response,
                                err,
                                used_stream_id,
                                final_progress,
                            );
                        }
                    }
                    (record.session_id, record.last_model)
                };
                if let Err(err) = self.event_log.append(NewMemoryEntry {
                    addr: &event.addr,
                    direction: LogDirection::Out,
                    kind: event.kind,
                    sender: "agent",
                    trust: None,
                    event_id: Some(event.id.as_str()),
                    session_id: logged_sid.as_deref(),
                    model: logged_model.as_deref(),
                    op: None,
                    text: &turn.response,
                    ts_ms: completed_ms,
                }) {
                    eprintln!("kernel: failed appending outbound memory log: {err}");
                }
                let visible_reply = strip_think_blocks(&turn.response);
                let trimmed_reply = visible_reply.trim();
                if turn.outcome == TurnOutcome::Cancelled {
                    if let Some(ref mut prog) = final_progress {
                        prog.finalize(TaskStatus::Error);
                    }
                    if (event.kind == EventKind::Message && !event.ambient)
                        || used_stream_id.is_some()
                    {
                        let cancel_text = if trimmed_reply.is_empty() {
                            "(turn cancelled)"
                        } else {
                            trimmed_reply
                        };
                        return self.deliver_with_disposition(
                            event,
                            cancel_text,
                            used_stream_id,
                            final_progress,
                            "cancelled",
                        );
                    }
                    DeliveryOutcome::Done {
                        receipt_persisted: true,
                    }
                } else if turn.outcome == TurnOutcome::Refusal {
                    if let Some(ref mut prog) = final_progress {
                        prog.finalize(TaskStatus::Error);
                    }
                    if (event.kind == EventKind::Message && !event.ambient)
                        || used_stream_id.is_some()
                    {
                        let refusal_text = if trimmed_reply.is_empty() {
                            "(response refused by provider safety policy)"
                        } else {
                            trimmed_reply
                        };
                        return self.deliver_with_disposition(
                            event,
                            refusal_text,
                            used_stream_id,
                            final_progress,
                            "refusal",
                        );
                    }
                    DeliveryOutcome::Done {
                        receipt_persisted: true,
                    }
                } else if matches!(
                    turn.outcome,
                    TurnOutcome::BudgetStopped | TurnOutcome::MaxTokensTruncated
                ) {
                    if let Some(ref mut prog) = final_progress {
                        prog.finalize(TaskStatus::Error);
                    }
                    if !is_silent_for_event(event, trimmed_reply) {
                        self.clear_failure_notice(&event.addr);
                    }
                    self.deliver_with_disposition(
                        event,
                        &turn.response,
                        used_stream_id,
                        final_progress,
                        turn.outcome.as_str(),
                    )
                } else if external_turn && is_provider_error_reply(trimmed_reply) {
                    if let Some(ref mut prog) = final_progress {
                        prog.finalize(TaskStatus::Error);
                    }
                    if (event.kind == EventKind::Message && !event.ambient)
                        || used_stream_id.is_some()
                    {
                        return self.deliver_failure_notice(
                            event,
                            trimmed_reply,
                            used_stream_id,
                            final_progress,
                        );
                    }
                    DeliveryOutcome::Done {
                        receipt_persisted: true,
                    }
                } else {
                    if let Some(ref mut prog) = final_progress {
                        prog.finalize(TaskStatus::Complete);
                    }
                    if !is_silent_for_event(event, trimmed_reply) {
                        self.clear_failure_notice(&event.addr);
                    }
                    self.deliver_reply(event, &turn.response, used_stream_id, final_progress)
                }
            }
            Err(err) => {
                // Quarantine any steers that were ALREADY applied to a completed model step in this
                // failing turn (never replaying them standalone), while releasing positively rolled-back
                // unapplied steers cleanly back to inbox.
                if !consumed_steers.is_empty() {
                    let applied_count = err.applied_steers().min(consumed_steers.len());
                    let steer_reason = format!(
                        "parent turn {} failed after steer was applied: {err}",
                        event.id
                    );
                    self.resolve_claimed_steers(
                        consumed_steers,
                        applied_count,
                        SteerAppliedDisposition::QuarantineUncertain {
                            reason: &steer_reason,
                        },
                    );
                }
                eprintln!("kernel: turn failed on {}: {err}", event.addr);
                let is_cancel = err.is_cancelled();
                let failure = if is_cancel {
                    "(turn cancelled)".to_string()
                } else if err.had_side_effects() {
                    format!("(turn failed: {err}) Check for completed work before retrying.")
                } else {
                    format!("(turn failed: {err})")
                };
                self.log_outbound(
                    event,
                    session_id,
                    existing.as_ref().and_then(|r| r.last_model.as_deref()),
                    &failure,
                );
                if let Some(ref mut prog) = final_progress {
                    prog.finalize(TaskStatus::Error);
                }
                if (event.kind == EventKind::Message && !event.ambient) || used_stream_id.is_some()
                {
                    if is_cancel {
                        return self.deliver_with_disposition(
                            event,
                            &failure,
                            used_stream_id,
                            final_progress,
                            "cancelled",
                        );
                    }
                    return self.deliver_failure_notice(
                        event,
                        &failure,
                        used_stream_id,
                        final_progress,
                    );
                }
                DeliveryOutcome::Done {
                    receipt_persisted: true,
                }
            }
        }
    }

    /// Preserve the completed response, but never re-run work to repair local metadata.
    fn report_thread_save_failure(
        &self,
        event: &Event,
        response: &str,
        err: Error,
        stream_id: Option<String>,
        mut progress: Option<TurnProgress>,
    ) -> DeliveryOutcome {
        eprintln!("kernel: failed saving thread {}: {err}", event.addr);
        let notice = "(Thread state could not be saved. Check for completed work before retrying.)";
        let visible = strip_think_blocks(response);
        let text = if is_silent_for_event(event, visible.trim()) {
            notice.to_string()
        } else {
            format!("{}\n\n{notice}", visible.trim())
        };
        self.log_outbound(event, None, None, &text);
        if (event.kind == EventKind::Message && !event.ambient) || stream_id.is_some() {
            if let Some(ref mut prog) = progress {
                prog.finalize(TaskStatus::Error);
            }
            return self.deliver_with_disposition(event, &text, stream_id, progress, "failed");
        }
        DeliveryOutcome::Done {
            receipt_persisted: true,
        }
    }

    fn log_outbound(
        &self,
        event: &Event,
        session_id: Option<&str>,
        model: Option<&str>,
        text: &str,
    ) {
        self.log_outbound_op(event, session_id, model, None, text);
    }

    fn log_outbound_op(
        &self,
        event: &Event,
        session_id: Option<&str>,
        model: Option<&str>,
        op: Option<&str>,
        text: &str,
    ) {
        if let Err(err) = self.event_log.append(NewMemoryEntry {
            addr: &event.addr,
            direction: LogDirection::Out,
            kind: event.kind,
            sender: "agent",
            trust: None,
            event_id: Some(event.id.as_str()),
            session_id,
            model,
            op,
            text,
            ts_ms: now_ms(),
        }) {
            eprintln!("kernel: failed appending outbound memory log: {err}");
        }
    }

    fn handle_reset_command(&self, event: &Event, session_id: Option<&str>) -> DeliveryOutcome {
        if !is_authorized_control_sender(event) {
            if event.from_bot {
                return DeliveryOutcome::Done {
                    receipt_persisted: true,
                };
            }
            let msg = "Only an owner or lead can reset this conversation.";
            self.log_outbound(event, session_id, None, msg);
            return self.deliver_reply(event, msg, None, None);
        }
        let (msg, op) = match self.threads.reset_session(&event.addr) {
            Ok(_) => (EXPLICIT_RESET_REPLY.to_string(), Some("reset")),
            Err(err) => {
                eprintln!("kernel: /reset failed on {}: {err}", event.addr);
                (format!("(reset failed: {err})"), None)
            }
        };
        self.log_outbound_op(event, session_id, None, op, &msg);
        self.deliver_reply(event, &msg, None, None)
    }

    fn apply_heartbeat_overrides(
        layout: &Layout,
        addr: &Address,
        engine_info: &Value,
        thread_cfg: Option<&ThreadConfig>,
        env: &mut Vec<(String, String)>,
    ) {
        let dedicated_effort =
            addr.is_system() && thread_cfg.and_then(|c| c.effort.as_deref()).is_some();
        let dedicated_model =
            addr.is_system() && thread_cfg.and_then(|c| c.model.as_deref()).is_some();
        if !dedicated_effort {
            if let Some(effort) = layout.resolve_env(&["COOK_HEARTBEAT_EFFORT"]) {
                if !effort.eq_ignore_ascii_case("inherit")
                    && !effort.eq_ignore_ascii_case("default")
                {
                    set_env_var(env, "COOK_EFFORT", effort);
                }
            } else if engine_info
                .get("effort")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                // Default heartbeat triage to low reasoning effort whenever the engine uses effort.
                set_env_var(env, "COOK_EFFORT", "low");
            }
        }
        if !dedicated_model {
            if let Some(model) = layout.resolve_env(&["COOK_HEARTBEAT_MODEL"]) {
                set_env_var(env, "COOK_MODEL", model);
            }
        }
    }

    fn render_rollover_continuity(
        &self,
        event: &Event,
        exclude_seq: Option<u64>,
    ) -> Option<String> {
        let records =
            self.event_log
                .recent_for_addr(&event.addr, MAX_CONTINUITY_RECORDS, exclude_seq);
        if records.is_empty() {
            return None;
        }
        let mut formatted: Vec<String> = Vec::new();
        let mut total_chars = 0usize;
        // Pack newest turns first so the most recent context is always preserved under budget,
        // then reverse back into chronological order.
        for rec in records.iter().rev() {
            let clean = if rec.direction == LogDirection::Out {
                strip_think_blocks(&rec.text)
            } else {
                rec.text.clone()
            };
            let trimmed = clean.trim();
            if trimmed.is_empty()
                || (rec.direction == LogDirection::Out && is_silence_reply(trimmed))
            {
                continue;
            }
            let excerpt = truncate_chars(trimmed, MAX_CONTINUITY_RECORD_CHARS);
            let role = match rec.direction {
                LogDirection::In => rec.sender.as_str(),
                LogDirection::Out => "agent",
            };
            let trust_suffix = rec
                .trust
                .map(|t| format!(" ({})", t.as_str()))
                .unwrap_or_default();
            let line = format!(
                "- [seq {} | {} | {role}{trust_suffix}]: {excerpt}",
                rec.seq, rec.iso_utc
            );
            let line_chars = line.chars().count();
            if !formatted.is_empty() && total_chars + line_chars > MAX_CONTINUITY_TOTAL_CHARS {
                break;
            }
            total_chars += line_chars;
            formatted.push(line);
        }
        if formatted.is_empty() {
            return None;
        }
        formatted.reverse();
        Some(format!(
            "[Thread continuity — recent turns on {} carried across session rollover; full history in state/memory/events.jsonl]\n{}",
            event.addr,
            formatted.join("\n")
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_turn_prompts_for_engine(
        &self,
        engine: &dyn Engine,
        role: EngineRole,
        thread_cfg: Option<&ThreadConfig>,
        event: &Event,
        need: SystemPromptNeed,
        prev_prompt_hash: Option<u64>,
        workdir: &Path,
        attempt: u32,
        include_continuity: bool,
        exclude_seq: Option<u64>,
    ) -> (Option<String>, String, u64) {
        let surgery = if engine.supports_session_surgery() {
            SessionSurgerySupport::Supported
        } else {
            SessionSurgerySupport::ResetOnly
        };
        let mut engine_info = overlay_engine_info(engine.info(), thread_cfg, role);
        if event.kind == EventKind::Signal && event.sender == "heartbeat" {
            let dedicated_model =
                event.addr.is_system() && thread_cfg.and_then(|c| c.model.as_deref()).is_some();
            let dedicated_effort =
                event.addr.is_system() && thread_cfg.and_then(|c| c.effort.as_deref()).is_some();
            if let Some(map) = engine_info.as_object_mut() {
                if !dedicated_model {
                    if let Some(model) = self.layout.resolve_env(&["COOK_HEARTBEAT_MODEL"]) {
                        map.insert("model".into(), json!(model));
                    }
                }
                if !dedicated_effort {
                    if let Some(effort) = self.layout.resolve_env(&["COOK_HEARTBEAT_EFFORT"]) {
                        if !effort.eq_ignore_ascii_case("inherit")
                            && !effort.eq_ignore_ascii_case("default")
                        {
                            map.insert("effort".into(), json!(effort));
                        }
                    } else if map
                        .get("effort")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        map.insert("effort".into(), json!("low"));
                    }
                }
            }
        }
        let (assembled_system, prompt_hash) = self
            .prompt_cache
            .lock()
            .expect("prompt cache lock poisoned")
            .get_or_build(&self.layout, workdir, surgery, &engine_info, thread_cfg);
        let changed = prev_prompt_hash.is_some_and(|h| h != prompt_hash);
        let system =
            if (need == SystemPromptNeed::Required || changed) && !assembled_system.is_empty() {
                Some(assembled_system)
            } else {
                None
            };
        let kind_label = match event.kind {
            EventKind::Message => "message",
            EventKind::Signal => "signal",
        };
        let sender_label = match event.trust {
            Some(tier) => format!("{} ({})", event.sender, tier.as_str()),
            None => event.sender.clone(),
        };
        let mut header = format!(
            "[{kind_label} from {sender_label} on {} at {}]",
            event.addr,
            iso_utc(event.ts_ms)
        );
        if changed && need == SystemPromptNeed::OnlyIfChanged {
            header.push_str("\n[harness: identity/system/runtime/memory updated]");
        }
        if attempt > 1 {
            header.push_str(&format!(
                "\n[harness: retry attempt #{attempt} — previous attempt was interrupted before completion; inspect current state before repeating any side-effecting action]"
            ));
        }
        if event.ambient {
            if event.addressed_to_other {
                header.push_str(
                    "\n[Ambient channel: addressed to someone else. Reply SILENCE unless you truly must add something.]",
                );
            } else {
                header.push_str(
                    "\n[Ambient channel: reply SILENCE unless addressed or genuinely worth adding to.]",
                );
            }
        } else if event.kind == EventKind::Signal && event.sender == "heartbeat" {
            header.push_str(
                "\n[Signal: heartbeat triage — act concisely only if genuinely needed, avoid redundant tool calls when details are already inline, and reply NO_UPDATE if nothing requires notifying the user.]",
            );
        } else if event.kind == EventKind::Signal {
            header.push_str(
                "\n[Signal: take any needed action; reply NO_UPDATE if nothing requires notifying the user.]",
            );
        }
        let body = if include_continuity {
            if let Some(continuity) = self.render_rollover_continuity(event, exclude_seq) {
                format!("{continuity}\n\n{header}\n{}", event.text)
            } else {
                format!("{header}\n{}", event.text)
            }
        } else {
            format!("{header}\n{}", event.text)
        };
        (system, body, prompt_hash)
    }

    fn clear_failure_notice(&self, addr: &Address) {
        self.last_failure_notice
            .lock()
            .expect("failure notice lock poisoned")
            .remove(addr);
    }

    fn deliver_failure_notice(
        &self,
        event: &Event,
        text: &str,
        stream_id: Option<String>,
        progress: Option<TurnProgress>,
    ) -> DeliveryOutcome {
        let mut cooldown_sig: Option<String> = None;
        if stream_id.is_none() {
            let sig = failure_notice_signature(text);
            let now = Instant::now();
            let notices = self
                .last_failure_notice
                .lock()
                .expect("failure notice lock poisoned");
            if let Some((prev_sig, prev_at)) = notices.get(&event.addr) {
                if prev_sig == &sig && now.duration_since(*prev_at) < FAILURE_NOTICE_COOLDOWN {
                    eprintln!(
                        "kernel: suppressing duplicate failure notice ({sig}) on {}",
                        event.addr
                    );
                    return DeliveryOutcome::Done {
                        receipt_persisted: true,
                    };
                }
            }
            cooldown_sig = Some(sig);
        }
        let outcome = self.deliver_with_disposition(event, text, stream_id, progress, "failed");
        if matches!(outcome, DeliveryOutcome::Done { .. }) {
            if let Some(sig) = cooldown_sig {
                let now = Instant::now();
                let mut notices = self
                    .last_failure_notice
                    .lock()
                    .expect("failure notice lock poisoned");
                if notices.len() >= MAX_TRACKED_FAILURE_NOTICES {
                    notices.retain(|_, (_, at)| now.duration_since(*at) < FAILURE_NOTICE_COOLDOWN);
                }
                notices.insert(event.addr.clone(), (sig, now));
            }
        }
        outcome
    }

    fn deliver_reply(
        &self,
        event: &Event,
        raw_reply: &str,
        stream_id: Option<String>,
        progress: Option<TurnProgress>,
    ) -> DeliveryOutcome {
        self.deliver_with_disposition(event, raw_reply, stream_id, progress, "reply")
    }

    fn deliver_with_disposition(
        &self,
        event: &Event,
        raw_reply: &str,
        stream_id: Option<String>,
        progress: Option<TurnProgress>,
        disposition: &str,
    ) -> DeliveryOutcome {
        let visible = strip_think_blocks(raw_reply);
        let trimmed = visible.trim();
        if is_silent_for_event(event, trimmed) {
            // If a partial draft was already streamed, finalize it cleanly instead of leaving it dangling.
            if let Some(sid) = stream_id {
                let _ = self.outbox.push(&Outbound {
                    id: next_id("out"),
                    addr: event.addr.clone(),
                    text: String::new(),
                    ts_ms: now_ms(),
                    reply_to_bot: event.from_bot,
                    stream_id: Some(sid),
                    partial: false,
                    recipient_id: event.sender_id.clone(),
                    progress: None,
                    in_reply_to: Some(event.id.clone()),
                    disposition: Some("silent".to_string()),
                });
            }
            return DeliveryOutcome::Done {
                receipt_persisted: true,
            };
        }
        // Never let a fallback failure/quarantine notice overwrite an already-prepared reply.
        if disposition == "failed" {
            if let PreparedLookup::Valid {
                delivery: existing, ..
            } = self.lookup_prepared(event)
            {
                if existing.state == "pending"
                    && existing.outbound.disposition.as_deref() == Some("reply")
                {
                    eprintln!(
                        "kernel: refusing to overwrite pending prepared reply for {} with failure notice",
                        event.addr
                    );
                    return DeliveryOutcome::PendingRetry;
                }
            }
        }
        let now = now_ms();
        let out = Outbound {
            id: next_id("out"),
            addr: event.addr.clone(),
            text: trimmed.to_string(),
            ts_ms: now,
            reply_to_bot: event.from_bot,
            stream_id,
            partial: false,
            recipient_id: event.sender_id.clone(),
            progress,
            in_reply_to: Some(event.id.clone()),
            disposition: Some(disposition.to_string()),
        };
        let mut prep = PreparedDelivery {
            addr: event.addr.clone(),
            event_id: event.id.clone(),
            payload_hash: Some(Self::event_payload_hash(event)),
            state: "pending".to_string(),
            delivery_attempts: 0,
            next_retry_ms: 0,
            updated_ms: now,
            outbox_file: None,
            outbound: out,
        };
        let disk_saved = self.save_prepared(event, &prep);
        if let Err(ref err) = disk_saved {
            eprintln!(
                "kernel: could not persist prepared reply for {} to disk (kept in-memory for retry): {err}",
                event.addr
            );
        }
        match self.publish_prepared(event, &mut prep) {
            Ok(receipt_persisted) => DeliveryOutcome::Done { receipt_persisted },
            Err(_) => {
                if disk_saved.is_err() {
                    eprintln!(
                        "kernel: outbox push AND prepared-disk persistence both failed for {}; answer held in RAM until repaired",
                        event.addr
                    );
                }
                DeliveryOutcome::PendingRetry
            }
        }
    }

    pub(super) fn wait_for_drain(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().expect("queue lock poisoned");
        guard.accepting = false;
        while !guard.active.is_empty() {
            let now = Instant::now();
            if now >= deadline {
                eprintln!(
                    "kernel: drain timed out with {} active address(es)",
                    guard.active.len()
                );
                break;
            }
            let (next, _) = self
                .drained
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .expect("drained condvar poisoned");
            guard = next;
        }
        drop(guard);
        self.retry_unpersisted_published(u64::MAX);
    }
}

fn is_silent_for_event(event: &Event, visible_trimmed: &str) -> bool {
    if event.kind == EventKind::Signal || event.ambient {
        is_silence_reply(visible_trimmed)
    } else {
        visible_trimmed.is_empty()
    }
}

fn is_authorized_control_sender(ev: &Event) -> bool {
    match ev.trust {
        Some(TrustTier::Owner | TrustTier::Lead) => true,
        Some(TrustTier::Peer | TrustTier::External) => false,
        // Untagged events are only trusted for control actions on local transports (`cli:`, `system:`).
        None => !ev.from_bot && matches!(ev.addr.plugin(), "cli" | "system"),
    }
}

fn is_steerable_event(ev: &Event) -> bool {
    ev.kind == EventKind::Message
        && !ev.ambient
        && is_authorized_control_sender(ev)
        && !is_reset_command(&ev.text)
}

fn read_cancel_requested_ms(path: &Path) -> Option<u64> {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("requested_ms").and_then(Value::as_u64))
}

/// Remove any cancel marker that was written strictly before this turn started.
fn prune_stale_cancel_marker(path: &Path, turn_started_ms: u64) {
    if !path.exists() {
        return;
    }
    if let Some(req_ms) = read_cancel_requested_ms(path) {
        if req_ms < turn_started_ms {
            let _ = fs::remove_file(path);
        }
    }
}

/// Consume a cancel marker only if it was written at/after `turn_started_ms` (or has no timestamp).
fn consume_fresh_cancel_marker(path: &Path, turn_started_ms: u64) -> bool {
    if !path.exists() {
        return false;
    }
    let fresh = read_cancel_requested_ms(path).is_none_or(|req_ms| req_ms >= turn_started_ms);
    let _ = fs::remove_file(path);
    fresh
}

/// Format one fallback catch-up entry, reserving budget for the mandatory outcome footer,
/// omission pointer, and event ID BEFORE packing applied steers (newest-first) so a busy
/// multi-steer fallback turn NEVER clips its own final outcome or exceeds `max_chars`.
fn format_fallback_catchup_entry(
    event_id: &str,
    event_text: &str,
    applied_steers: &[(String, String)],
    outcome: &str,
    reply_preview: &str,
    max_chars: usize,
) -> (String, bool) {
    let pointer_reserve = FALLBACK_CATCHUP_OMITTED_HEADER.chars().count() + 1;
    let entry_cap = max_chars.saturating_sub(pointer_reserve);
    let outcome_body = if reply_preview.is_empty() {
        "(empty)"
    } else {
        reply_preview
    };
    let footer_prefix = format!("\n  fallback outcome ({outcome}): ");
    let max_footer_body = entry_cap
        .saturating_sub(footer_prefix.chars().count())
        .min(500);
    let footer = format!(
        "{footer_prefix}{}",
        truncate_chars(outcome_body, max_footer_body)
    );
    let header_prefix = format!("- event {event_id}: ");
    let header_avail = entry_cap
        .saturating_sub(footer.chars().count())
        .saturating_sub(header_prefix.chars().count());
    let header = if header_avail > 0 {
        format!(
            "{header_prefix}{}",
            truncate_chars(event_text.trim(), header_avail.min(300))
        )
    } else {
        truncate_chars(
            &format!("- event {event_id}"),
            entry_cap.saturating_sub(footer.chars().count()),
        )
    };
    let mut rem = entry_cap.saturating_sub(header.chars().count() + footer.chars().count());
    let mut kept_steers: Vec<String> = Vec::new();
    let mut omitted_any = false;
    for (sid, stext) in applied_steers.iter().rev() {
        let line = format!(
            "\n  applied steer {sid}: {}",
            truncate_chars(stext.trim(), 300)
        );
        let len = line.chars().count();
        if len <= rem {
            rem -= len;
            kept_steers.push(line);
        } else {
            omitted_any = true;
        }
    }
    kept_steers.reverse();
    let mut entry = header;
    for line in kept_steers {
        entry.push_str(&line);
    }
    entry.push_str(&footer);
    (entry, omitted_any)
}

fn append_fallback_catchup(
    prev: Option<&str>,
    new_entry: &str,
    entry_omitted: bool,
    max_chars: usize,
) -> String {
    let mut omitted = entry_omitted;
    let mut entries: Vec<String> = Vec::new();
    if let Some(prev_str) = prev.map(str::trim).filter(|s| !s.is_empty()) {
        for line in prev_str.lines() {
            if line == FALLBACK_CATCHUP_OMITTED_HEADER {
                omitted = true;
                continue;
            }
            if line.starts_with("- event ") {
                entries.push(line.to_string());
            } else if let Some(last) = entries.last_mut() {
                last.push('\n');
                last.push_str(line);
            } else {
                entries.push(line.to_string());
            }
        }
    }
    let fresh = new_entry.trim();
    if !fresh.is_empty() {
        entries.push(fresh.to_string());
    }
    let render = |omitted_flag: bool, list: &[String]| -> String {
        if omitted_flag {
            format!("{FALLBACK_CATCHUP_OMITTED_HEADER}\n{}", list.join("\n"))
        } else {
            list.join("\n")
        }
    };
    while entries.len() > 1 && render(omitted, &entries).chars().count() > max_chars {
        entries.remove(0);
        omitted = true;
    }
    let out = render(omitted, &entries);
    if out.chars().count() > max_chars {
        truncate_chars(&out, max_chars)
    } else {
        out
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineRole {
    Primary,
    Fallback,
}

fn set_env_var(env: &mut Vec<(String, String)>, key: &str, value: impl Into<String>) {
    let val = value.into();
    if let Some((_, existing)) = env.iter_mut().find(|(k, _)| k == key) {
        *existing = val;
    } else {
        env.push((key.to_string(), val));
    }
}

fn overlay_engine_info(
    mut info: Value,
    thread_cfg: Option<&ThreadConfig>,
    role: EngineRole,
) -> Value {
    let Some(cfg) = thread_cfg else {
        return info;
    };
    let Some(map) = info.as_object_mut() else {
        return info;
    };
    match role {
        EngineRole::Primary => {
            if let Some(m) = cfg.model.as_deref() {
                map.insert("model".into(), json!(m));
            }
            if let Some(e) = cfg.effort.as_deref() {
                map.insert("effort".into(), json!(e));
            }
            if let Some(t) = cfg.service_tier.as_deref() {
                map.insert("service_tier".into(), json!(t));
            }
        }
        EngineRole::Fallback => {
            if let Some(m) = cfg.fallback_model.as_deref() {
                map.insert("model".into(), json!(m));
            }
            if let Some(e) = cfg.fallback_effort.as_deref() {
                map.insert("effort".into(), json!(e));
            }
        }
    }
    if let Some(steps) = cfg.max_tool_steps {
        map.insert("max_tool_steps".into(), json!(steps));
    }
    if let Some(secs) = cfg.turn_timeout_secs {
        map.insert("turn_timeout_secs".into(), json!(secs));
    }
    if let Some(tokens) = cfg.max_tokens {
        map.insert("max_tokens".into(), json!(tokens));
    }
    if let Some(chars) = cfg.max_history_chars {
        map.insert("max_history_chars".into(), json!(chars));
    }
    info
}

fn apply_thread_config_env(
    thread_cfg: Option<&ThreadConfig>,
    role: EngineRole,
    env: &mut Vec<(String, String)>,
) {
    let Some(cfg) = thread_cfg else {
        return;
    };
    match role {
        EngineRole::Primary => {
            if let Some(m) = cfg.model.as_deref() {
                set_env_var(env, "COOK_MODEL", m);
            }
            if let Some(e) = cfg.effort.as_deref() {
                set_env_var(env, "COOK_EFFORT", e);
            }
            if let Some(t) = cfg.service_tier.as_deref() {
                set_env_var(env, "COOK_SERVICE_TIER", t);
            }
        }
        EngineRole::Fallback => {
            if let Some(m) = cfg.fallback_model.as_deref() {
                set_env_var(env, "COOK_MODEL", m);
            }
            if let Some(e) = cfg.fallback_effort.as_deref() {
                set_env_var(env, "COOK_EFFORT", e);
            }
        }
    }
    if let Some(steps) = cfg.max_tool_steps {
        set_env_var(env, "COOK_MAX_TOOL_STEPS", steps.to_string());
    }
    if let Some(secs) = cfg.turn_timeout_secs {
        set_env_var(env, "COOK_TURN_TIMEOUT_SECS", secs.to_string());
    }
    if let Some(tokens) = cfg.max_tokens {
        set_env_var(env, "COOK_MAX_TOKENS", tokens.to_string());
    }
    if let Some(chars) = cfg.max_history_chars {
        set_env_var(env, "COOK_MAX_HISTORY_CHARS", chars.to_string());
    }
    if let Some(sub_eng) = cfg.subagent_engine.as_deref() {
        set_env_var(env, "COOK_SUBAGENT_ENGINE", sub_eng);
    }
    if let Some(sub_mod) = cfg.subagent_model.as_deref() {
        set_env_var(env, "COOK_SUBAGENT_MODEL", sub_mod);
    }
    if let Some(sub_eff) = cfg.subagent_effort.as_deref() {
        set_env_var(env, "COOK_SUBAGENT_EFFORT", sub_eff);
    }
    if let Some(parent) = cfg.parent_addr.as_ref() {
        set_env_var(env, "COOK_PARENT_ADDR", parent.to_string());
    }
}
