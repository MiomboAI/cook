//! Deterministic zero-crate property tests and TLA+ counterexample replay witnesses
//! grounded in `specs/tla/{DeliveryAndSilence,Layer0Promotion,RecurringTimer,RallyProtocol}.tla`.
//!
//! Uses only the Rust standard library, `cook`'s existing public crate API, and `serde_json`
//! (already a direct dependency of `cook` — zero new crates in `Cargo.toml`).

use cook::boot::{promote_binary, run_bootloader, BootConfig};
use cook::ctl::trigger_reload;
use cook::engine::{MockEngine, TurnResult};
use cook::kernel::run_kernel;
use cook::store::{
    create_private_dirs, next_id, now_ms, write_json_atomic, Address, Event, EventKind, InboxSpool,
    Layout, Outbound, PromoteMeta, ThreadConfig, ThreadRecord, ThreadStore, TimerEntry, TimerStore,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// Deterministic PRNG (XorShift64) + RAII Temp Layout
// ============================================================================

#[derive(Debug, Clone)]
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "bound must be positive");
        (self.next_u64() as usize) % bound
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn choose<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.next_usize(items.len())]
    }
}

struct TempLayout {
    layout: Layout,
}

impl TempLayout {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cook-formal-{tag}-{}-{}-{seq}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        create_private_dirs(&dir).expect("create temp layout dir");
        let layout = Layout::new(dir);
        layout.ensure_dirs().expect("ensure layout dirs");
        Self { layout }
    }

    fn layout(&self) -> &Layout {
        &self.layout
    }
}

impl Drop for TempLayout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.layout.root());
    }
}

fn wait_ready(layout: &Layout, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !layout.ready_path().exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        layout.ready_path().exists(),
        "kernel did not reach READY within {timeout:?}"
    );
}

fn wait_for_ready_pid(layout: &Layout, avoid_pid: Option<u64>, timeout: Duration) -> u64 {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(raw) = fs::read_to_string(layout.ready_path()) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(pid) = val.get("pid").and_then(serde_json::Value::as_u64) {
                    if Some(pid) != avoid_pid {
                        return pid;
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for READY pid (avoid={avoid_pid:?})");
}

fn wait_inbox_empty(layout: &Layout, timeout: Duration) {
    let spool = InboxSpool::new(layout.inbox_dir());
    let deadline = Instant::now() + timeout;
    while spool.count() > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        spool.count(),
        0,
        "inbox did not drain within {timeout:?} ({} remaining)",
        spool.count()
    );
}

fn read_outbox_messages(layout: &Layout, plugin: &str) -> Vec<Outbound> {
    let dir = layout.outbox_dir(plugin);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(msg) = serde_json::from_str::<Outbound>(&raw) {
                out.push(msg);
            }
        }
    }
    out
}

fn agent_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cook"))
}

// ============================================================================
// Reference Specification Oracle for src/kernel/reply.rs
// ============================================================================

fn oracle_strip_think(raw: &str) -> String {
    fn find_ci(hay: &str, needle_lower: &str) -> Option<usize> {
        let n = needle_lower.len();
        if n == 0 || hay.len() < n {
            return None;
        }
        let hb = hay.as_bytes();
        let nb = needle_lower.as_bytes();
        (0..=hb.len() - n).find(|&i| {
            hb[i..i + n]
                .iter()
                .zip(nb.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        })
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = find_ci(rest, "<think>") {
        let before = &rest[..start];
        let after = &rest[start + "<think>".len()..];
        if let Some(end) = find_ci(after, "</think>") {
            out.push_str(before);
            rest = &after[end + "</think>".len()..];
        } else if out.trim().is_empty() && before.trim().is_empty() {
            rest = "";
            break;
        } else {
            out.push_str(rest);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn oracle_is_silent(kind: EventKind, ambient: bool, raw_reply: &str) -> (bool, String) {
    let visible = oracle_strip_think(raw_reply);
    let trimmed = visible.trim().to_string();
    if trimmed.is_empty() {
        return (true, trimmed);
    }
    let cleaned = trimmed.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '*' | '_' | '"' | '\'' | '.' | '!' | '[' | ']' | '(' | ')' | ' ' | '\n' | '\r'
        )
    });
    let explicit = !cleaned.is_empty()
        && (cleaned.eq_ignore_ascii_case("SILENCE") || cleaned.eq_ignore_ascii_case("NO_REPLY"));
    let ambient_or_signal = explicit
        || (!cleaned.is_empty()
            && (cleaned.eq_ignore_ascii_case("SILENT")
                || cleaned.eq_ignore_ascii_case("NO_UPDATE")
                || cleaned.eq_ignore_ascii_case("HEARTBEAT_OK")));
    let silent = if kind == EventKind::Signal || ambient {
        ambient_or_signal
    } else {
        explicit
    };
    (silent, trimmed)
}

fn randomize_ascii_case(rng: &mut XorShift64, s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphabetic() {
                if rng.next_bool() {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            } else {
                c
            }
        })
        .collect()
}

fn generate_reply_case(rng: &mut XorShift64) -> (EventKind, bool, String) {
    const TOKENS: &[&str] = &[
        "SILENCE",
        "NO_REPLY",
        "NO_UPDATE",
        "SILENT",
        "HEARTBEAT_OK",
        "",
        "   \n\r  ",
        "SILENCE is golden",
        "NO_UPDATE needed today",
        "NO_REPLY_EXTRA",
        "SILENTLY done",
        "[]",
        "()",
        "Done.",
        "Ok 👍",
        "静默 SILENCE 🤫",
        "مرحبا بالعالم",
        "café naïve résumé",
        "“SILENCE”",
        "`\tSILENCE\t`",
    ];
    const WRAPPERS: &[&str] = &[
        "", "`", "``", "**", "*", "_", "\"", "'", ".", "!", "[", "]", "(", ")", " ", "\n", "\r\n",
    ];
    const THINK_BODIES: &[&str] = &[
        "addressed to someone else",
        "日本語の思考プロセス 🦀",
        "deciding whether to speak",
        "",
    ];

    let mode = rng.next_usize(3);
    let (kind, ambient) = match mode {
        0 => (EventKind::Message, false),
        1 => (EventKind::Message, true),
        _ => (EventKind::Signal, false),
    };

    let base = *rng.choose(TOKENS);
    let cased = if rng.next_bool() {
        randomize_ascii_case(rng, base)
    } else {
        base.to_string()
    };

    let mut body = String::new();
    let left_n = rng.next_usize(3);
    for _ in 0..left_n {
        body.push_str(rng.choose(WRAPPERS));
    }
    body.push_str(&cased);
    let right_n = rng.next_usize(3);
    for _ in 0..right_n {
        body.push_str(rng.choose(WRAPPERS));
    }

    let final_reply = match rng.next_usize(5) {
        0 => body,
        1 => {
            let open = randomize_ascii_case(rng, "<think>");
            let close = randomize_ascii_case(rng, "</think>");
            format!("{open}{}{close}\n{body}", rng.choose(THINK_BODIES))
        }
        2 => {
            let open = randomize_ascii_case(rng, "<think>");
            let close = randomize_ascii_case(rng, "</think>");
            format!(
                "{open}{}{close} {body} {open}more{close}",
                rng.choose(THINK_BODIES)
            )
        }
        3 => {
            // Unclosed leading <think> must strip the entire reply to empty (silent).
            let open = randomize_ascii_case(rng, "<think>");
            format!("  {open}{}", rng.choose(THINK_BODIES))
        }
        _ => {
            // Literal <think> after visible prose must be preserved.
            format!("Note: <think> literal — {body}")
        }
    };

    (kind, ambient, final_reply)
}

// ============================================================================
// 1. Property Test: reply.rs Silence Classification (2,048 Generated Cases)
// ============================================================================

#[test]
fn prop_reply_silence_classification_2048_cases() {
    const TOTAL_CASES: usize = 2_048;
    const LANES: usize = 32;

    let tmp = TempLayout::new("prop-reply-2048");
    let layout = tmp.layout().clone();
    let mut rng = XorShift64::new(0xC00B_511E_CAFE_2048);

    struct CaseSpec {
        id: String,
        kind: EventKind,
        ambient: bool,
        raw_reply: String,
        expect_silent: bool,
        expect_visible: String,
    }

    let mut cases = Vec::with_capacity(TOTAL_CASES);
    let mut reply_by_tag: HashMap<String, String> = HashMap::with_capacity(TOTAL_CASES);

    for i in 0..TOTAL_CASES {
        let (kind, ambient, raw_reply) = generate_reply_case(&mut rng);
        let (expect_silent, expect_visible) = oracle_is_silent(kind, ambient, &raw_reply);
        let id = format!("rep-{i:04}");
        let tag = format!("CASE_TAG_{i:04}");
        reply_by_tag.insert(tag, raw_reply.clone());
        cases.push(CaseSpec {
            id,
            kind,
            ambient,
            raw_reply,
            expect_silent,
            expect_visible,
        });
    }

    let reply_map = Arc::new(reply_by_tag);
    let engine = {
        let reply_map = Arc::clone(&reply_map);
        Arc::new(MockEngine::from_fn(move |req| {
            let tag = req
                .prompt
                .lines()
                .last()
                .expect("prompt has case tag line")
                .trim();
            let raw = reply_map
                .get(tag)
                .unwrap_or_else(|| panic!("missing reply for tag {tag:?}"))
                .clone();
            Ok(TurnResult {
                response: raw,
                session_id: Some("sess-prop".to_string()),
                ..TurnResult::default()
            })
        }))
    };

    let spool = InboxSpool::new(layout.inbox_dir());
    let base_ts = now_ms();
    for (i, c) in cases.iter().enumerate() {
        let addr = Address::try_new(format!("cli:lane-{}", i % LANES)).expect("addr");
        let ev = Event {
            id: c.id.clone(),
            addr,
            kind: c.kind,
            sender: if c.kind == EventKind::Signal {
                "timer".to_string()
            } else {
                "user".to_string()
            },
            text: format!("CASE_TAG_{i:04}"),
            ts_ms: base_ts + i as u64,
            from_bot: false,
            ambient: c.ambient,
            addressed_to_other: false,
            sender_id: None,
            trust: None,
        };
        spool.push(&ev).expect("push reply test event");
    }

    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };

    wait_ready(&layout, Duration::from_secs(10));
    wait_inbox_empty(&layout, Duration::from_secs(45));
    stop.store(true, Ordering::Relaxed);
    handle
        .join()
        .expect("kernel thread join")
        .expect("kernel exit ok");

    let outbox = read_outbox_messages(&layout, "cli");
    let mut by_reply_to: HashMap<String, Vec<Outbound>> = HashMap::new();
    for msg in outbox {
        if let Some(ev_id) = msg.in_reply_to.clone() {
            by_reply_to.entry(ev_id).or_default().push(msg);
        }
    }

    let mut silent_verified = 0usize;
    let mut visible_verified = 0usize;
    for c in &cases {
        let msgs = by_reply_to.get(&c.id).map(Vec::as_slice).unwrap_or(&[]);
        if c.expect_silent {
            assert!(
                msgs.is_empty(),
                "case {} (kind={:?}, ambient={}, raw={:?}) expected SILENT but emitted {:?}",
                c.id,
                c.kind,
                c.ambient,
                c.raw_reply,
                msgs
            );
            silent_verified += 1;
        } else {
            assert_eq!(
                msgs.len(),
                1,
                "case {} (kind={:?}, ambient={}, raw={:?}) expected 1 visible outbox msg, got {}",
                c.id,
                c.kind,
                c.ambient,
                c.raw_reply,
                msgs.len()
            );
            assert_eq!(
                msgs[0].text, c.expect_visible,
                "case {} visible reply mismatch for raw={:?}",
                c.id, c.raw_reply
            );
            visible_verified += 1;
        }
    }
    assert!(
        silent_verified > 400 && visible_verified > 400,
        "expected balanced silent ({silent_verified}) and visible ({visible_verified}) coverage"
    );
}

// ============================================================================
// 2. Property Test: prompt.rs Bounded Hot-Memory Window (1,024 UTF-8 Cases)
// ============================================================================

fn generate_hot_memory_string(rng: &mut XorShift64, idx: usize) -> String {
    const ATOMS: &[&str] = &[
        "a",
        "Z",
        "0",
        " ",
        "\n",
        "é",
        "ü",
        "Я",
        "م",
        "日",
        "本",
        "語",
        "中",
        "🦀",
        "🚀",
        "🧪",
        "e\u{0301}",
        "👨\u{200d}👩\u{200d}👧\u{200d}👦",
    ];
    let target_chars = match idx {
        0 => 0,
        1 => 1,
        2 => 5_499,
        3 => 5_500,
        4 => 5_501,
        5 => 6_500,
        6 => 11_999,
        7 => 12_000,
        8 => 12_001,
        9 => 12_002,
        10 => 12_500,
        11 => 16_000,
        12 => 22_000,
        _ => match rng.next_usize(4) {
            0 => rng.next_usize(256),
            1 => 11_950 + rng.next_usize(120),
            2 => 12_001 + rng.next_usize(8_000),
            _ => rng.next_usize(18_000),
        },
    };
    let include_newlines = rng.next_bool();
    let mut s = String::with_capacity(target_chars.saturating_mul(2));
    if target_chars > 0 {
        s.push_str("HEAD");
    }
    while s.chars().count() + 4 < target_chars {
        let atom = *rng.choose(ATOMS);
        if !include_newlines && atom == "\n" {
            s.push('x');
        } else {
            s.push_str(atom);
        }
    }
    while s.chars().count() < target_chars {
        s.push('T');
    }
    if target_chars >= 8 {
        // Ensure distinct sentinel suffix so tail preservation is directly checkable.
        let keep = target_chars - 4;
        let mut prefix: String = s.chars().take(keep).collect();
        prefix.push_str("TAIL");
        prefix
    } else {
        s
    }
}

fn extract_hot_memory_section(system_prompt: &str) -> Option<&str> {
    const HEADER: &str = "[L0 Hot Memory Cache (memory.md)]\n";
    let start = system_prompt.find(HEADER)? + HEADER.len();
    let rest = &system_prompt[start..];
    // Next top-level section (if any) starts with "\n\n[" (e.g., [Skills] / [MCP] / [Thread ...]).
    let end = rest.find("\n\n[").unwrap_or(rest.len());
    Some(&rest[..end])
}

#[test]
fn prop_prompt_hot_memory_truncation_1024_cases() {
    const TOTAL_CASES: usize = 1_024;
    const MAX_HOT_MEMORY_CHARS: usize = 12_000;
    // `format_hot_memory_window` keeps head <= 5_500 and tail <= 6_500 (sum <= 12_000)
    // and inserts the ~126-char omission notice when total > 12_000.
    const MAX_OMISSION_BANNER_CHARS: usize = 200;

    let tmp = TempLayout::new("prop-prompt-1024");
    let layout = tmp.layout().clone();
    let mut rng = XorShift64::new(0xA11C_E000_1200_1024);

    let (tx, rx) = mpsc::channel::<Option<String>>();
    let tx = Arc::new(Mutex::new(tx));
    let engine = {
        let tx = Arc::clone(&tx);
        Arc::new(MockEngine::from_fn(move |req| {
            tx.lock()
                .expect("tx lock")
                .send(req.system.map(str::to_string))
                .expect("send captured system prompt");
            Ok(TurnResult {
                response: "SILENCE".to_string(),
                session_id: Some("sess-mem".to_string()),
                ..TurnResult::default()
            })
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout, Duration::from_secs(10));

    let spool = InboxSpool::new(layout.inbox_dir());
    let threads = ThreadStore::new(layout.threads_dir());
    let mut verbatim_count = 0usize;
    let mut truncated_count = 0usize;

    for i in 0..TOTAL_CASES {
        let raw_mem = generate_hot_memory_string(&mut rng, i);
        fs::write(layout.memory_cache_path(), &raw_mem).expect("write memory.md");

        // Fresh address + unique ThreadConfig guarantees PromptCache always recomputes
        // even when two iterations finish in the same filesystem mtime tick.
        let addr = Address::try_new(format!("cli:mem-{i:04}")).expect("addr");
        let rec = ThreadRecord {
            addr: addr.clone(),
            session_id: None,
            last_model: None,
            updated_ms: now_ms(),
            usage: None,
            revision: 0,
            engine: None,
            prompt_hash: None,
            fallback_catchup: None,
            config: Some(Box::new(ThreadConfig {
                model: Some(format!("prop-m-{i}")),
                ..ThreadConfig::default()
            })),
        };
        threads.save(&rec).expect("save thread config");

        let ev = Event {
            id: format!("mem-ev-{i:04}"),
            addr,
            kind: EventKind::Message,
            sender: "user".to_string(),
            text: "ping".to_string(),
            ts_ms: now_ms(),
            from_bot: false,
            ambient: true,
            addressed_to_other: false,
            sender_id: None,
            trust: None,
        };
        spool.push(&ev).expect("push memory test event");

        let sys_opt = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|e| panic!("timed out waiting for prompt case {i}: {e}"));
        let sys = sys_opt.unwrap_or_else(|| panic!("case {i}: expected system prompt on turn 1"));
        let trimmed = raw_mem.trim();
        let trimmed_chars = trimmed.chars().count();

        let section = extract_hot_memory_section(&sys);
        if trimmed.is_empty() {
            assert!(
                section.is_none(),
                "case {i}: empty memory.md should omit hot memory section"
            );
        } else if trimmed_chars <= MAX_HOT_MEMORY_CHARS {
            let rendered =
                section.unwrap_or_else(|| panic!("case {i}: missing hot memory section"));
            assert_eq!(
                rendered, trimmed,
                "case {i} (chars={trimmed_chars}): expected verbatim preservation <= 12000"
            );
            verbatim_count += 1;
        } else {
            let rendered =
                section.unwrap_or_else(|| panic!("case {i}: missing truncated memory section"));
            let rendered_chars = rendered.chars().count();
            assert!(
                rendered.contains("…(omitted ~"),
                "case {i} (chars={trimmed_chars}): expected omission marker in truncated memory"
            );
            assert!(
                rendered_chars <= MAX_HOT_MEMORY_CHARS + MAX_OMISSION_BANNER_CHARS,
                "case {i}: rendered chars {rendered_chars} exceeded bounded ceiling"
            );
            if trimmed.starts_with("HEAD") {
                assert!(
                    rendered.starts_with("HEAD"),
                    "case {i}: truncated memory lost HEAD prefix"
                );
            }
            if trimmed.ends_with("TAIL") {
                assert!(
                    rendered.ends_with("TAIL"),
                    "case {i}: truncated memory lost TAIL suffix"
                );
            }
            truncated_count += 1;
        }
    }

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("kernel join").expect("kernel exit ok");

    assert!(
        verbatim_count > 200 && truncated_count > 200,
        "expected broad coverage of both verbatim ({verbatim_count}) and truncated ({truncated_count}) windows"
    );
}

// ============================================================================
// 3. Property Test: store/spools.rs Recurring Timer Schedules (500 Runs)
// ============================================================================

#[test]
fn prop_recurring_timer_randomized_schedules_500_runs() {
    let mut rng = XorShift64::new(0x71AE_5001_BEEF_0500);

    for run in 0..500usize {
        let tmp = TempLayout::new("prop-timer");
        let timers = TimerStore::new(tmp.layout().timers_dir());
        let addr = Address::try_new("cli:timer-prop").expect("addr");
        let mut clock = 1_700_000_000_000u64;
        let interval_secs = (rng.next_u64() % 120) + 1;
        let initial = timers
            .schedule_with_interval(addr, interval_secs, Some(interval_secs), "tick", clock)
            .expect("schedule recurring timer");
        let timer_id = initial.id.clone();

        let mut cancelled_ack = false;
        let mut held_claim: Option<(PathBuf, TimerEntry)> = None;
        let mut last_finished_fire_ms: Option<u64> = None;

        for step in 0..18usize {
            let op = rng.next_usize(6);
            match op {
                0 => {
                    // Advance clock past next due slot.
                    clock = clock.saturating_add(interval_secs * 1_000 * (1 + rng.next_u64() % 3));
                }
                1 => {
                    // Claim due timer (if none currently held).
                    if held_claim.is_none() {
                        let due = timers.list_due(clock).expect("list_due");
                        if let Some((path, entry)) = due.into_iter().next() {
                            if let Some(claimed) = timers.claim(&path).expect("claim") {
                                held_claim = Some((claimed, entry));
                            }
                        }
                    }
                }
                2 => {
                    // Finish currently claimed timer (schedules successor iff not cancelled).
                    if let Some((claimed, entry)) = held_claim.take() {
                        let before_cancel = cancelled_ack;
                        timers
                            .finish_fired(&claimed, &entry, clock)
                            .expect("finish_fired");
                        if !before_cancel {
                            if let Some(prev_fire) = last_finished_fire_ms {
                                assert!(
                                    entry.fire_at_ms >= prev_fire,
                                    "run {run} step {step}: non-monotonic fire_at_ms"
                                );
                            }
                            last_finished_fire_ms = Some(entry.fire_at_ms);
                        }
                    }
                }
                3 => {
                    // Cancel timer ID (even while a claim is in flight!).
                    let removed = timers.cancel(&timer_id).expect("cancel");
                    if removed {
                        cancelled_ack = true;
                    }
                }
                4 => {
                    // Simulated crash while holding a claim, followed by sequential startup recovery.
                    if let Some((claimed, entry)) = held_claim.take() {
                        let simulate_crash_after_succ = rng.next_bool() && !cancelled_ack;
                        if simulate_crash_after_succ && claimed.exists() {
                            // Write successor file as if crash occurred right between
                            // spools.rs:1353 (write successor) and spools.rs:1355 (remove claim).
                            let next_fire = entry
                                .fire_at_ms
                                .saturating_add(interval_secs.saturating_mul(1_000));
                            let succ = TimerEntry {
                                fire_at_ms: next_fire,
                                ..entry.clone()
                            };
                            let succ_path = tmp
                                .layout()
                                .timers_dir()
                                .join(format!("{:013}-{}.json", succ.fire_at_ms, succ.id));
                            write_json_atomic(&succ_path, &succ).expect("write crashed successor");
                        }
                        let _ = timers.recover_abandoned_claims();
                    }
                }
                _ => {
                    // Startup recovery when idle.
                    if held_claim.is_none() {
                        let _ = timers.recover_abandoned_claims();
                    }
                }
            }

            // Invariants checked after EVERY step:
            let active = timers.list().expect("list timers");
            let active_for_id: Vec<&TimerEntry> =
                active.iter().filter(|e| e.id == timer_id).collect();

            if cancelled_ack {
                assert!(
                    active_for_id.is_empty(),
                    "run {run} step {step}: RESURRECTION AFTER CANCEL! active={active_for_id:?}"
                );
            }
            assert!(
                active_for_id.len() <= 1,
                "run {run} step {step}: DUPLICATE ACTIVE OCCURRENCES ({}) for {}: {:?}",
                active_for_id.len(),
                timer_id,
                active_for_id
            );
            if let Some(entry) = active_for_id.first() {
                assert_eq!(
                    (entry.fire_at_ms - initial.fire_at_ms) % (interval_secs * 1_000),
                    0,
                    "run {run} step {step}: cadence drift on fire_at_ms={}",
                    entry.fire_at_ms
                );
            }
        }
    }
}

// ============================================================================
// 4. Property Test: Normal Reply Fencing Across 256-Receipt Cache Eviction & Restart
// ============================================================================

#[test]
fn prop_normal_reply_fenced_after_256_receipt_cache_eviction_and_restart() {
    const PAD_EVENTS: usize = 264;
    const LANES: usize = 16;

    let tmp = TempLayout::new("prop-consumed-ledger");
    let layout = tmp.layout().clone();
    let target_addr = Address::try_new("cli:fenced-target").expect("addr");
    let target_event = Event {
        id: "ev-normal-fenced-0".to_string(),
        addr: target_addr.clone(),
        kind: EventKind::Message,
        sender: "derek".to_string(),
        text: "deploy release 1".to_string(),
        ts_ms: now_ms(),
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
        sender_id: None,
        trust: None,
    };

    let side_effects = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let make_engine = |counter: Arc<Mutex<HashMap<String, usize>>>| {
        Arc::new(MockEngine::from_fn(move |req| {
            let key = req.prompt.lines().last().unwrap_or("").trim().to_string();
            *counter
                .lock()
                .expect("counter lock")
                .entry(key)
                .or_insert(0) += 1;
            Ok(TurnResult {
                response: "Visible reply committed.".to_string(),
                session_id: Some("sess-fence".to_string()),
                ..TurnResult::default()
            })
        }))
    };

    // Phase 1: Process target event + 264 padding events to exceed MAX_PUBLISHED_RECEIPTS (256).
    let spool = InboxSpool::new(layout.inbox_dir());
    spool.push(&target_event).expect("push target event");
    let base_ts = now_ms() + 10;
    for i in 0..PAD_EVENTS {
        let ev = Event {
            id: format!("ev-pad-{i:04}"),
            addr: Address::try_new(format!("cli:pad-{}", i % LANES)).expect("pad addr"),
            kind: EventKind::Message,
            sender: "user".to_string(),
            text: format!("pad-{i:04}"),
            ts_ms: base_ts + i as u64,
            from_bot: false,
            ambient: false,
            addressed_to_other: false,
            sender_id: None,
            trust: None,
        };
        spool.push(&ev).expect("push pad event");
    }

    let stop1 = Arc::new(AtomicBool::new(false));
    let k1 = {
        let layout = layout.clone();
        let engine = make_engine(Arc::clone(&side_effects));
        let stop = Arc::clone(&stop1);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout, Duration::from_secs(10));
    wait_inbox_empty(&layout, Duration::from_secs(30));
    stop1.store(true, Ordering::Relaxed);
    k1.join().expect("join k1").expect("k1 exit");

    // Verify 256-entry receipt cache pruned old files while consumed.jsonl durably retained target.
    let prepared_json_files: Vec<PathBuf> = fs::read_dir(layout.prepared_dir())
        .expect("read prepared dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".json") && !n.ends_with(".uncertain.json"))
        })
        .collect();
    assert!(
        prepared_json_files.len() <= 256,
        "expected receipt cache pruned to <= 256, found {}",
        prepared_json_files.len()
    );
    let consumed_raw =
        fs::read_to_string(layout.consumed_ledger_path()).expect("consumed.jsonl exists");
    assert!(
        consumed_raw.contains("ev-normal-fenced-0"),
        "target event must be durably recorded in consumed.jsonl"
    );

    // Phase 2: Fresh kernel restart + duplicate transport redelivery of target_event.
    let mut redelivery = target_event.clone();
    redelivery.ts_ms = now_ms() + 1_000;
    spool.push(&redelivery).expect("push duplicate redelivery");

    let stop2 = Arc::new(AtomicBool::new(false));
    let k2 = {
        let layout = layout.clone();
        let engine = make_engine(Arc::clone(&side_effects));
        let stop = Arc::clone(&stop2);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout, Duration::from_secs(10));
    wait_inbox_empty(&layout, Duration::from_secs(10));
    stop2.store(true, Ordering::Relaxed);
    k2.join().expect("join k2").expect("k2 exit");

    let target_execs = side_effects
        .lock()
        .expect("counter lock")
        .get("deploy release 1")
        .copied()
        .unwrap_or(0);
    assert_eq!(
        target_execs, 1,
        "normal reply event must execute side effects at most ONCE across cache eviction + restart"
    );
    let target_outbox: Vec<Outbound> = read_outbox_messages(&layout, "cli")
        .into_iter()
        .filter(|m| m.in_reply_to.as_deref() == Some("ev-normal-fenced-0"))
        .collect();
    assert_eq!(
        target_outbox.len(),
        1,
        "duplicate redelivery must not emit a duplicate outbox reply"
    );
}

// ============================================================================
// 5. Property Test: boot/mod.rs Layer 0 Promotion & Rollback Replay
// ============================================================================

#[test]
fn prop_layer0_promotion_verify_and_rollback_replay() {
    let tmp = TempLayout::new("prop-boot");
    let layout = tmp.layout().clone();
    let bin = agent_bin();

    // Seed initial known-good binary at bin/current.
    let notify = Address::system("boot");
    let p0 = promote_binary(&layout, &bin, notify.clone(), Some("boot v0")).expect("promote v0");
    assert!(p0.release_path.is_file());

    let stop = Arc::new(AtomicBool::new(false));
    let boot_handle = {
        let config = BootConfig {
            layout: layout.clone(),
            ready_timeout: Duration::from_secs(3),
            min_uptime: Duration::from_millis(400),
            kernel_args: vec!["--mock".to_string()],
            initial_env_keys: HashSet::new().into_iter().collect(),
        };
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_bootloader(config, stop))
    };

    let pid1 = wait_for_ready_pid(&layout, None, Duration::from_secs(6));
    // Wait for min_uptime + mark_promotion_verified to retire pending_verify -> false.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut verified_v0 = false;
    while Instant::now() < deadline {
        if let Ok(raw) = fs::read_to_string(layout.promote_meta_path()) {
            if let Ok(meta) = serde_json::from_str::<PromoteMeta>(&raw) {
                if !meta.pending_verify && Path::new(&meta.release_path) == p0.release_path {
                    verified_v0 = true;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        verified_v0,
        "healthy promoted binary v0 must transition pending_verify -> false"
    );

    // Promote a broken binary and verify automatic rollback back to verified v0.
    let broken = layout.root().join("broken-prop.sh");
    fs::write(
        &broken,
        "#!/bin/sh\necho 'formal rollback probe' >&2\nexit 1\n",
    )
    .expect("write broken");
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o700)).expect("chmod broken");
    let p1 = promote_binary(&layout, &broken, notify, None).expect("promote broken");
    assert_eq!(
        p1.previous_target.as_deref(),
        Some(p0.release_path.as_path())
    );
    trigger_reload(&layout).expect("trigger reload");

    let pid2 = wait_for_ready_pid(&layout, Some(pid1), Duration::from_secs(6));
    assert_ne!(pid1, pid2);
    assert_eq!(
        fs::read_link(layout.current_bin()).expect("read_link current"),
        p0.release_path,
        "Layer 0 must roll back broken candidate to verified v0"
    );

    stop.store(true, Ordering::Relaxed);
    boot_handle
        .join()
        .expect("boot join")
        .expect("boot exit ok");
}

// ============================================================================
// CONFIRMED REAL-CODE COUNTEREXAMPLE WITNESSES (Current Unmodified `src/`)
//
// Each test below asserts the REQUIRED protocol safety invariant derived from
// our TLA+ models (`REAL_CURRENT_CODE_WINDOW = TRUE`) and is marked `#[ignore]`
// because it deterministically FAILS on unmodified `b776336` `src/`.
// Run `cargo test --test formal_properties -- --ignored` to reproduce all 4
// live counterexamples against current `src/`.
// ============================================================================

/// CONFIRMED P0 DEFECT — `src/kernel/worker.rs:3413-3432` (plus lines 2946, 2969, 3008, 3073, 3369).
///
/// Exact TLA+ counterexample (`DeliveryAndSilence_Buggy.cfg`):
/// When a turn executes irreversible tool side effects and returns `SILENCE` / `NO_REPLY`,
/// `deliver_with_disposition` skips `save_prepared` and `append_consumed_ledger` yet returns
/// `DeliveryOutcome::Done { receipt_persisted: true }`, causing `retire_owned_event` to delete
/// `.inflight` with zero durable consumption record. Any duplicate transport redelivery of the
/// same logical event ID re-executes the turn and its tool side effects!
///
/// Minimal fix: durably append to `consumed.jsonl` via `self.append_consumed_ledger(...)`
/// before returning `DeliveryOutcome::Done { receipt_persisted }` on silent suppression paths
/// (retaining `.inflight` if ledger persistence fails, matching `R8-02`).
#[test]
#[ignore = "CONFIRMED P0 BUG at src/kernel/worker.rs:3413-3432: silent turns skip consumed.jsonl yet clear .inflight, allowing duplicate side-effect replay"]
fn witness_p0_silent_turn_duplicate_side_effect_replay() {
    let tmp = TempLayout::new("witness-silent-p0");
    let layout = tmp.layout().clone();
    let side_effect_count = Arc::new(AtomicUsize::new(0));
    let engine = {
        let count = Arc::clone(&side_effect_count);
        Arc::new(MockEngine::from_fn(move |_req| {
            // Simulate an irreversible tool side effect (API call / DB write / bash command)
            // followed by intentional `SILENCE` suppression.
            count.fetch_add(1, Ordering::SeqCst);
            Ok(TurnResult {
                response: "SILENCE".to_string(),
                session_id: Some("sess-silent".to_string()),
                ..TurnResult::default()
            })
        }))
    };

    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let layout = layout.clone();
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_kernel(layout, engine, stop))
    };
    wait_ready(&layout, Duration::from_secs(10));

    let spool = InboxSpool::new(layout.inbox_dir());
    let addr = Address::try_new("slack:C12345").expect("addr");
    let ev = Event {
        id: "slack-evt-9001".to_string(),
        addr,
        kind: EventKind::Message,
        sender: "derek".to_string(),
        text: "log expense silently".to_string(),
        ts_ms: now_ms(),
        from_bot: false,
        ambient: true,
        addressed_to_other: false,
        sender_id: Some("U1".to_string()),
        trust: None,
    };

    // Delivery #1: runs tool side effect and finishes with SILENCE.
    spool.push(&ev).expect("push first delivery");
    wait_inbox_empty(&layout, Duration::from_secs(10));
    assert_eq!(side_effect_count.load(Ordering::SeqCst), 1);

    // Delivery #2: duplicate transport redelivery of the exact same logical event ID.
    let mut dup = ev.clone();
    dup.ts_ms = now_ms() + 50;
    spool.push(&dup).expect("push duplicate redelivery");
    wait_inbox_empty(&layout, Duration::from_secs(10));

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("kernel join").expect("kernel exit ok");

    // SAFETY INVARIANT (NoDuplicateSideEffect): MUST stay 1!
    // Current src/kernel/worker.rs:3413-3432 FAILS here with actual = 2.
    assert_eq!(
        side_effect_count.load(Ordering::SeqCst),
        1,
        "CONFIRMED P0 BUG: silent turn duplicate redelivery re-executed side effects"
    );
}

/// CONFIRMED P0/P1 DEFECT — `src/boot/mod.rs:141-144`.
///
/// Exact TLA+ counterexample (`Layer0Promotion_Buggy.cfg` -> `AlwaysBootableValidVersion`):
/// `promote_binary` unconditionally overwrites `bin/previous` with `bin/current` even when
/// `bin/current` is still unverified (`pending_verify == true`). Two overlapping broken
/// promotions erase the last known-good verified binary from `bin/previous` permanently.
///
/// Minimal fix: only overwrite `bin/previous` when `bin/current` is already verified (or refuse
/// overlapping promotions while `last-promote.json` has `pending_verify == true` for `current`).
#[test]
#[ignore = "CONFIRMED P0/P1 BUG at src/boot/mod.rs:141-144: overlapping unverified promotion overwrites bin/previous with unverified binary"]
fn witness_p0_boot_overlapping_unverified_promotion_overwrites_previous() {
    let tmp = TempLayout::new("witness-boot-prev");
    let layout = tmp.layout().clone();
    let good_bin = agent_bin();
    let notify = Address::system("boot");

    // Establish verified good v0 at bin/current.
    let v0 = promote_binary(&layout, &good_bin, notify.clone(), None).expect("promote v0");
    write_json_atomic(
        &layout.promote_meta_path(),
        &PromoteMeta {
            notify_addr: notify.clone(),
            release_path: v0.release_path.display().to_string(),
            occurrence_id: Some(next_id("prom")),
            promoted_ms: now_ms(),
            pending_verify: false,
            continuation_note: None,
        },
    )
    .expect("mark v0 verified");

    // Overlapping promotion #1: broken v1 (still pending_verify = true).
    let broken1 = layout.root().join("broken-v1.sh");
    fs::write(&broken1, "#!/bin/sh\nexit 1\n").expect("write broken1");
    fs::set_permissions(&broken1, fs::Permissions::from_mode(0o700)).expect("chmod broken1");
    let _v1 = promote_binary(&layout, &broken1, notify.clone(), None).expect("promote v1");

    // Overlapping promotion #2: broken v2 before v1 ever verifies.
    let broken2 = layout.root().join("broken-v2.sh");
    fs::write(&broken2, "#!/bin/sh\nexit 1\n").expect("write broken2");
    fs::set_permissions(&broken2, fs::Permissions::from_mode(0o700)).expect("chmod broken2");
    let _v2 = promote_binary(&layout, &broken2, notify, None).expect("promote v2");

    // SAFETY INVARIANT (AlwaysBootableValidVersion): bin/previous MUST still point to verified v0!
    // Current src/boot/mod.rs:141-144 FAILS here because bin/previous was overwritten with broken v1.
    let prev_target = fs::read_link(layout.previous_bin()).expect("read_link previous");
    assert_eq!(
        prev_target, v0.release_path,
        "CONFIRMED P0/P1 BUG: bin/previous lost verified v0 and now points to unverified v1 ({prev_target:?})"
    );
}

/// CONFIRMED P1 DEFECT — `src/boot/mod.rs:145-162` (crash between `current` swap and `PromoteMeta` write).
///
/// Exact TLA+ counterexample (`Layer0Promotion_Buggy.cfg` -> `CrashConvergesToVerifiedVersion`):
/// Because `promote_binary` swaps `bin/current` BEFORE writing `state/last-promote.json`, a crash
/// in that window leaves `bin/current -> v2` while `last-promote.json` still names `v1`. When
/// `cook boot` boots healthy `v2` past `min_uptime`, `mark_promotion_verified` sees
/// `meta.release_path != active_bin` and returns without recording `v2` as verified — leaving
/// healthy `v2` permanently unprotected against spurious rollback to obsolete `v1`.
///
/// Minimal fix: write `PromoteMeta` BEFORE swapping `bin/current`, serialize promotions via a
/// lock/pending check, and CAS-verify `occurrence_id` in `mark_promotion_verified`.
#[test]
#[ignore = "CONFIRMED P1 BUG at src/boot/mod.rs:145-162: crash between bin/current swap and PromoteMeta write leaves healthy v2 permanently unrecorded"]
fn witness_p1_boot_crash_between_current_swap_and_meta_write() {
    let tmp = TempLayout::new("witness-boot-crash");
    let layout = tmp.layout().clone();
    let bin = agent_bin();
    let notify = Address::system("boot");

    // Stage and verify v1.
    let v1 = promote_binary(&layout, &bin, notify.clone(), None).expect("promote v1");
    let v1_meta = PromoteMeta {
        notify_addr: notify.clone(),
        release_path: v1.release_path.display().to_string(),
        occurrence_id: Some(next_id("prom")),
        promoted_ms: now_ms(),
        pending_verify: false,
        continuation_note: None,
    };
    write_json_atomic(&layout.promote_meta_path(), &v1_meta).expect("write v1 verified meta");

    // Stage healthy v2 and simulate crash right after boot/mod.rs:145 (bin/current swapped)
    // and BEFORE boot/mod.rs:151 (last-promote.json still holds v1_meta).
    let v2 = promote_binary(&layout, &bin, notify, Some("v2 note")).expect("promote v2");
    write_json_atomic(&layout.promote_meta_path(), &v1_meta)
        .expect("restore pre-crash stale meta for v1");

    let stop = Arc::new(AtomicBool::new(false));
    let boot_handle = {
        let config = BootConfig {
            layout: layout.clone(),
            ready_timeout: Duration::from_secs(3),
            min_uptime: Duration::from_millis(300),
            kernel_args: vec!["--mock".to_string()],
            initial_env_keys: HashSet::new().into_iter().collect(),
        };
        let stop = Arc::clone(&stop);
        thread::spawn(move || run_bootloader(config, stop))
    };

    let _pid = wait_for_ready_pid(&layout, None, Duration::from_secs(6));
    thread::sleep(Duration::from_millis(700));
    stop.store(true, Ordering::Relaxed);
    boot_handle
        .join()
        .expect("boot join")
        .expect("boot exit ok");

    // SAFETY INVARIANT: after healthy v2 passed READY + min_uptime, promote_meta must reflect v2.
    // Current src/boot/mod.rs FAILS here: last-promote.json still names v1.
    let meta: PromoteMeta = serde_json::from_str(
        &fs::read_to_string(layout.promote_meta_path()).expect("read promote meta"),
    )
    .expect("parse promote meta");
    assert_eq!(
        Path::new(&meta.release_path),
        v2.release_path.as_path(),
        "CONFIRMED P1 BUG: healthy active v2 was never recorded as verified in last-promote.json"
    );
}

/// CONFIRMED P0/P1 DEFECT — `src/store/spools.rs:1215-1266` (`recover_abandoned_claims` is unlocked).
///
/// Exact TLA+ counterexample (`RecurringTimer_Buggy.cfg` -> `NoResurrectionAfterCancel`):
/// After a crash between writing successor `T2` (`spools.rs:1353`) and unlinking `.claiming-T1`
/// (`spools.rs:1355`), `cook ctl timers cancel <id>` acquires `.timers.lock` (`spools.rs:1392`)
/// and unlinks `T2`. Before `cancel` unlinks `.claiming-T1`, a restarting kernel executes
/// unlocked `recover_abandoned_claims()` (`src/kernel/mod.rs:88` -> `spools.rs:1215`), observes
/// an empty `active_max_fire`, and renames `.claiming-T1` back to active `T1`! `cancel` then gets
/// `NotFound` on `.claiming-T1` (ignored at `spools.rs:1435`) and returns `Ok(true)` while `T1`
/// is resurrected on disk forever!
///
/// Minimal fix: wrap `TimerStore::recover_abandoned_claims` in `self.with_lock(|| { ... })`.
#[test]
#[ignore = "CONFIRMED P0/P1 BUG at src/store/spools.rs:1215-1266: recover_abandoned_claims does not acquire .timers.lock and races with cancel to resurrect cancelled recurring timers"]
fn witness_p0_timer_unlocked_recover_races_locked_cancel() {
    let tmp = TempLayout::new("witness-timer-race");
    let timers_dir = tmp.layout().timers_dir();
    let timers = TimerStore::new(timers_dir.clone());
    let addr = Address::try_new("cli:timer-race").expect("addr");
    let timer_id = "tmr-race-1".to_string();

    // Post-crash disk state between spools.rs:1353 (wrote T2) and spools.rs:1355 (remove claim T1).
    let t1 = TimerEntry {
        id: timer_id.clone(),
        addr: addr.clone(),
        prompt: "recurring".to_string(),
        fire_at_ms: 1_000,
        created_ms: 500,
        interval_secs: Some(1),
    };
    let t2 = TimerEntry {
        fire_at_ms: 2_000,
        ..t1.clone()
    };
    let claim_t1 = timers_dir.join(format!(
        ".claiming-999-1-{:013}-{timer_id}.json",
        t1.fire_at_ms
    ));
    let active_t2 = timers_dir.join(format!("{:013}-{timer_id}.json", t2.fire_at_ms));
    write_json_atomic(&claim_t1, &t1).expect("write .claiming-T1");
    write_json_atomic(&active_t2, &t2).expect("write active T2");

    // Hold `.timers.lock` (`LOCK_EX`), reproducing `TimerStore::cancel` mid-loop right after
    // unlinking `active_t2` (`removed = true`) and before unlinking `claim_t1`.
    let lock_path = timers_dir.join(".timers.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .expect("open .timers.lock");
    // SAFETY: `lock_file` holds an open valid file descriptor for the duration of this test.
    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
    assert_eq!(rc, 0, "flock LOCK_EX failed");

    fs::remove_file(&active_t2).expect("cancel unlinks T2 under lock");

    // Spawn restarting kernel's `recover_abandoned_claims()` while `.timers.lock` is STILL HELD.
    let (done_tx, done_rx) = mpsc::channel::<usize>();
    let recover_thread = {
        let timers = timers.clone();
        thread::spawn(move || {
            let n = timers.recover_abandoned_claims();
            let _ = done_tx.send(n);
        })
    };

    // Wait briefly to see if `recover_abandoned_claims()` illegally ran while `.timers.lock` is held.
    let raced_while_locked = done_rx.recv_timeout(Duration::from_millis(200)).ok();

    // Finish `cancel`'s loop: attempt to remove `claim_t1` (ignoring NotFound per spools.rs:1435)
    // and release `.timers.lock`.
    let _ = fs::remove_file(&claim_t1);
    // SAFETY: releasing the exclusive lock acquired above on the same valid descriptor.
    let _ = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    drop(lock_file);

    recover_thread.join().expect("join recover thread");
    let remaining = timers.list().expect("list remaining timers");

    // SAFETY INVARIANT (NoResurrectionAfterCancel):
    // `recover_abandoned_claims()` MUST block on `.timers.lock` and recover 0 timers;
    // NO active timer file may survive an acknowledged `cancel()`.
    // Current src/store/spools.rs:1215-1266 FAILS here: raced_while_locked = Some(1) and remaining has T1!
    assert!(
        raced_while_locked.is_none() && remaining.is_empty(),
        "CONFIRMED P0/P1 BUG: unlocked recover_abandoned_claims raced with locked cancel \
         (raced_while_locked={raced_while_locked:?}, resurrected={remaining:?})"
    );
}
