//! Layer 0 immutable watchdog, daemon supervisor, and atomic release promotion with auto-rollback.
//!
//! `cook boot` supervises BOTH `bin/current kernel` (with automatic rollback to `bin/previous`
//! if a promoted binary crashes or hangs before `run/ready` or `min_uptime`) AND any configured
//! plugin daemons (`daemons.json` / `COOK_DAEMONS`, hot-restartable via `cook ctl restart <name|all>`).

mod daemons;

pub(crate) use self::daemons::validate_daemons_json;
use self::daemons::DaemonSupervisor;
use crate::error::{Error, Result};
use crate::kernel::EXIT_RELOAD;
use crate::store::{
    build_fresh_child_env, create_private_dirs, event_payload_hash, next_id, next_seq, now_ms,
    parse_env_file, read_regular_file_nofollow, replace_symlink_atomic, signal_pid,
    verify_owned_dir_no_symlink, write_json_atomic, Address, Event, InboxSpool, Layout,
    PromoteMeta,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DEFAULT_READY_TIMEOUT_SECS: u64 = 15;
const DEFAULT_MIN_UPTIME_SECS: u64 = 3;
const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 65;
const MAX_BACKOFF_SECS: u64 = 30;
const STDERR_RING_CAP: usize = 8_192;
const STDERR_JOIN_GRACE: Duration = Duration::from_millis(300);

/// Configuration for [`run_bootloader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootConfig {
    /// Instance layout.
    pub layout: Layout,
    /// Maximum wait for `run/ready` matching child PID.
    pub ready_timeout: Duration,
    /// Minimum healthy uptime after `READY` before crashes stop triggering rollback.
    pub min_uptime: Duration,
    /// Extra arguments forwarded to `<current> kernel` (e.g. `["--mock"]`).
    pub kernel_args: Vec<String>,
    /// Keys loaded from `.env` at bootloader startup (stripped from inherited env before
    /// re-applying `.env` on every child spawn so edits & deletions take effect live).
    pub initial_env_keys: BTreeSet<String>,
}

impl BootConfig {
    /// Load bootloader settings from environment variables and `.env` without mutating global env.
    #[must_use]
    pub fn from_env(layout: Layout, kernel_args: Vec<String>) -> Self {
        let dotenv = parse_env_file(&layout.env_path());
        let env_or = |k: &str| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| dotenv.get(k).filter(|v| !v.trim().is_empty()).cloned())
        };
        let ready_secs = env_or("COOK_BOOT_READY_TIMEOUT_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_READY_TIMEOUT_SECS);
        let min_uptime_secs = env_or("COOK_BOOT_MIN_UPTIME_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_MIN_UPTIME_SECS);
        Self {
            layout,
            ready_timeout: Duration::from_secs(ready_secs),
            min_uptime: Duration::from_secs(min_uptime_secs),
            kernel_args,
            initial_env_keys: dotenv.into_keys().collect(),
        }
    }
}

/// Outcome of staging and activating a new binary via [`promote_binary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromoteOutcome {
    /// Immutable path inside `bin/releases/`.
    pub release_path: PathBuf,
    /// Previous target saved at `bin/previous`, if any.
    pub previous_target: Option<PathBuf>,
}

/// Serialize Layer 0 promotion, health verification, and rollback across processes/threads
/// using an exclusive advisory lock (`state/.promote.lock`) so symlink swaps and `PromoteMeta`
/// transitions cannot interleave (`Layer0Promotion.tla`).
fn with_promote_lock<T>(layout: &Layout, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use std::os::fd::AsRawFd;
    let state_parent = layout
        .promote_meta_path()
        .parent()
        .unwrap_or_else(|| layout.root())
        .to_path_buf();
    create_private_dirs(&state_parent)?;
    let lock_path = state_parent.join(".promote.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|err| Error::io(format!("opening promote lock {}", lock_path.display()), err))?;
    // SAFETY: `lock_file` holds an open file descriptor owned by this function.
    let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
    if rc != 0 {
        return Err(Error::io(
            format!("acquiring promote lock {}", lock_path.display()),
            io::Error::last_os_error(),
        ));
    }
    struct UnlockGuard<'a>(&'a fs::File);
    impl Drop for UnlockGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: releasing the lock acquired above on the same valid fd.
            let _ = unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
        }
    }
    let _guard = UnlockGuard(&lock_file);
    f()
}

/// Stage `source_binary` in `bin/releases/`, save `bin/previous`, atomically flip
/// `bin/current`, and optionally drop a continuation note into `state/inbox/`.
///
/// # Errors
///
/// Returns an error if `source_binary` is missing/non-executable or filesystem ops fail.
pub fn promote_binary(
    layout: &Layout,
    source_binary: &Path,
    notify_addr: Address,
    continuation_note: Option<&str>,
) -> Result<PromoteOutcome> {
    layout.ensure_dirs()?;
    let meta = fs::metadata(source_binary)
        .map_err(|err| Error::io(format!("inspecting {}", source_binary.display()), err))?;
    if !meta.is_file() || (meta.permissions().mode() & 0o111 == 0) {
        return Err(Error::invalid_input(format!(
            "candidate binary must be an executable regular file: {}",
            source_binary.display()
        )));
    }

    let ts = now_ms();
    let release_name = format!("cook-{ts}-{}-{}", std::process::id(), next_seq());
    let release_path = layout.releases_dir().join(&release_name);
    let tmp_path = layout.releases_dir().join(format!(".{release_name}.tmp"));

    create_private_dirs(&layout.releases_dir())?;
    let copy_res = (|| -> io::Result<()> {
        let mut src = fs::File::open(source_binary)?;
        let mut dst = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&tmp_path)?;
        io::copy(&mut src, &mut dst)?;
        dst.set_permissions(fs::Permissions::from_mode(0o700))?;
        dst.sync_all()?;
        drop(dst);
        fs::rename(&tmp_path, &release_path)?;
        Ok(())
    })();
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::io(
            format!("staging release binary {}", release_path.display()),
            err,
        ));
    }

    with_promote_lock(layout, || {
        let previous_target = resolve_link_or_file(&layout.current_bin());
        let existing_meta = read_regular_file_nofollow(&layout.promote_meta_path())
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<PromoteMeta>(&raw).ok());
        // Preserve the last verified `bin/previous`: never overwrite an existing `bin/previous`
        // with an unverified `bin/current` during overlapping promotions (`AlwaysBootableValidVersion`).
        let current_is_unverified = existing_meta.as_ref().is_some_and(|m| {
            m.pending_verify && previous_target.as_deref() == Some(Path::new(&m.release_path))
        });
        let has_existing_previous =
            resolve_link_or_file(&layout.previous_bin()).is_some_and(|p| p.exists());
        if let Some(ref prev) = previous_target {
            if !current_is_unverified || !has_existing_previous {
                replace_symlink_atomic(&layout.previous_bin(), prev)?;
            }
        }

        // Write `PromoteMeta` BEFORE swapping `bin/current` so a crash between steps can never
        // leave an active binary with stale older metadata (`CrashConvergesToVerifiedVersion`).
        let note_clean = continuation_note
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        let occurrence_id = Some(next_id("prom"));
        write_json_atomic(
            &layout.promote_meta_path(),
            &PromoteMeta {
                notify_addr,
                release_path: release_path.display().to_string(),
                occurrence_id,
                promoted_ms: ts,
                pending_verify: true,
                continuation_note: note_clean,
            },
        )?;
        replace_symlink_atomic(&layout.current_bin(), &release_path)?;

        Ok(PromoteOutcome {
            release_path,
            previous_target,
        })
    })
}

/// Supervise `bin/current kernel` (with automatic rollback) alongside any configured daemons.
///
/// # Errors
///
/// Returns an error if directories cannot be initialized or no bootable binary exists.
pub fn run_bootloader(config: BootConfig, stop: Arc<AtomicBool>) -> Result<()> {
    config.layout.ensure_dirs()?;
    if !config.layout.current_bin().exists()
        && fs::symlink_metadata(config.layout.current_bin()).is_err()
    {
        let exe =
            std::env::current_exe().map_err(|err| Error::io("locating current executable", err))?;
        replace_symlink_atomic(&config.layout.current_bin(), &exe)?;
    }

    // Daemons run on a dedicated stop flag and remain alive while the kernel drains on shutdown,
    // shutting down cleanly only after the kernel loop exits and `daemons` is dropped.
    let daemons = DaemonSupervisor::spawn(config.layout.clone(), config.initial_env_keys.clone());
    let dotenv = parse_env_file(&config.layout.env_path());
    let shutdown_grace = std::env::var("COOK_BOOT_SHUTDOWN_GRACE_SECS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| dotenv.get("COOK_BOOT_SHUTDOWN_GRACE_SECS").cloned())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&v| v > 0)
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_SHUTDOWN_GRACE_SECS));

    let mut backoff_secs: u64 = 1;
    while !stop.load(Ordering::Relaxed) {
        let Some(active_bin) = resolve_link_or_file(&config.layout.current_bin()) else {
            if attempt_rollback(
                &config.layout,
                &config.layout.current_bin(),
                "bin/current missing",
                "",
            ) {
                backoff_secs = 1;
                continue;
            }
            return Err(Error::msg("bin/current is missing"));
        };
        let _ = fs::remove_file(config.layout.ready_path());

        let spawned = match spawn_kernel_child(&active_bin, &config) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("boot: spawn failed for {}: {err}", active_bin.display());
                if attempt_rollback(&config.layout, &active_bin, &err.to_string(), "") {
                    backoff_secs = 1;
                    continue;
                }
                sleep_interruptible(Duration::from_secs(backoff_secs), &stop);
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
                continue;
            }
        };
        let mut child = spawned.child;
        let stderr_ring = spawned.stderr_ring;
        let stderr_handle = spawned.stderr_handle;

        let pid = child.id();
        match wait_for_ready(
            &mut child,
            pid,
            &config.layout.ready_path(),
            config.ready_timeout,
            &stop,
        ) {
            ReadyOutcome::Stopped => {
                terminate_graceful(&mut child, shutdown_grace);
                break;
            }
            ReadyOutcome::Failed(reason) => {
                terminate_immediate(&mut child);
                join_stderr_grace(stderr_handle, STDERR_JOIN_GRACE);
                let stderr = snapshot_ring(&stderr_ring);
                eprintln!("boot: {} failed startup ({reason})", active_bin.display());
                if attempt_rollback(&config.layout, &active_bin, &reason, &stderr) {
                    backoff_secs = 1;
                    continue;
                }
                sleep_interruptible(Duration::from_secs(backoff_secs), &stop);
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
            }
            ReadyOutcome::Ready(ready_at) => {
                backoff_secs = 1;
                let Some(status) = wait_until_exit(
                    &mut child,
                    &stop,
                    ready_at,
                    config.min_uptime,
                    &config.layout,
                    &active_bin,
                ) else {
                    terminate_graceful(&mut child, shutdown_grace);
                    break;
                };
                if status.code() == Some(EXIT_RELOAD) {
                    eprintln!("boot: graceful reload requested; respawning bin/current");
                    continue;
                }
                let uptime = ready_at.elapsed();
                if !status.success() && uptime < config.min_uptime {
                    join_stderr_grace(stderr_handle, STDERR_JOIN_GRACE);
                    let stderr = snapshot_ring(&stderr_ring);
                    let reason = format!(
                        "exited {status} {}ms after READY (< {}ms)",
                        uptime.as_millis(),
                        config.min_uptime.as_millis()
                    );
                    eprintln!("boot: early crash ({reason})");
                    if attempt_rollback(&config.layout, &active_bin, &reason, &stderr) {
                        continue;
                    }
                } else {
                    eprintln!("boot: kernel exited {status} after {}s", uptime.as_secs());
                }
                sleep_interruptible(Duration::from_secs(backoff_secs), &stop);
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
            }
        }
    }
    // Kernel is now stopped and drained; stop supervised daemons cleanly.
    drop(daemons);
    Ok(())
}

enum ReadyOutcome {
    Ready(Instant),
    Failed(String),
    Stopped,
}

pub(super) fn resolve_link_or_file(path: &Path) -> Option<PathBuf> {
    if let Ok(target) = fs::read_link(path) {
        let resolved = if target.is_absolute() {
            target
        } else {
            path.parent().unwrap_or_else(|| Path::new(".")).join(target)
        };
        return resolved.exists().then_some(resolved);
    }
    path.exists().then(|| path.to_path_buf())
}

struct SpawnedKernel {
    child: Child,
    stderr_ring: Arc<Mutex<Vec<u8>>>,
    stderr_handle: Option<JoinHandle<()>>,
}

fn spawn_kernel_child(bin: &Path, config: &BootConfig) -> Result<SpawnedKernel> {
    let child_env = build_fresh_child_env(
        config.layout.root(),
        &config.layout.env_path(),
        &config.initial_env_keys,
    );
    let mut child = Command::new(bin)
        .arg("kernel")
        .args(&config.kernel_args)
        .env_clear()
        .envs(child_env)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| Error::msg(format!("exec {}: {err}", bin.display())))?;

    let ring = Arc::new(Mutex::new(Vec::new()));
    let handle = child.stderr.take().map(|mut stderr| {
        let ring = Arc::clone(&ring);
        thread::spawn(move || {
            let mut buf = [0u8; 4_096];
            let mut out = io::stderr();
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = out.write_all(&buf[..n]);
                        let mut guard = ring.lock().expect("stderr ring lock poisoned");
                        guard.extend_from_slice(&buf[..n]);
                        if guard.len() > STDERR_RING_CAP {
                            let excess = guard.len() - STDERR_RING_CAP;
                            guard.drain(..excess);
                        }
                    }
                }
            }
        })
    });
    Ok(SpawnedKernel {
        child,
        stderr_ring: ring,
        stderr_handle: handle,
    })
}

fn join_stderr_grace(handle: Option<JoinHandle<()>>, grace: Duration) {
    let Some(h) = handle else {
        return;
    };
    let deadline = Instant::now() + grace;
    while !h.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if h.is_finished() {
        let _ = h.join();
    }
}

fn wait_for_ready(
    child: &mut Child,
    pid: u32,
    ready_path: &Path,
    timeout: Duration,
    stop: &AtomicBool,
) -> ReadyOutcome {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::Relaxed) {
            return ReadyOutcome::Stopped;
        }
        if ready_matches_pid(ready_path, pid) {
            return ReadyOutcome::Ready(Instant::now());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return ReadyOutcome::Failed(format!("exited before READY: {status}"))
            }
            Ok(None) => {}
            Err(err) => return ReadyOutcome::Failed(format!("wait error: {err}")),
        }
        if Instant::now() >= deadline {
            return ReadyOutcome::Failed(format!("missed run/ready within {}s", timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn ready_matches_pid(ready_path: &Path, expected_pid: u32) -> bool {
    fs::read_to_string(ready_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("pid").and_then(Value::as_u64))
        == Some(u64::from(expected_pid))
}

fn check_promote_receipt(receipt_path: &Path, occ_key: &str) -> Result<bool> {
    match read_regular_file_nofollow(receipt_path)? {
        None => Ok(false),
        Some(raw) if raw.trim() == occ_key => Ok(true),
        Some(_) => Err(Error::invalid_input(format!(
            "promote receipt {} content does not match occurrence {occ_key}",
            receipt_path.display()
        ))),
    }
}

fn mark_promotion_verified(
    layout: &Layout,
    active_bin: &Path,
    enqueued_occurrences: &mut BTreeSet<String>,
) -> bool {
    let path = layout.promote_meta_path();
    let state_parent = path.parent().unwrap_or_else(|| layout.root());
    if let Err(err) = verify_owned_dir_no_symlink(layout.root(), state_parent, true) {
        eprintln!("boot: invalid promotion state dir (refusing to retire promotion): {err}");
        return false;
    }
    match with_promote_lock(layout, || {
        let raw = match read_regular_file_nofollow(&path) {
            Ok(None) => return Ok(true),
            Ok(Some(raw)) => raw,
            Err(err) => {
                eprintln!(
                    "boot: invalid or symlinked promote metadata (refusing to retire promotion): {err}"
                );
                return Ok(false);
            }
        };
        let mut meta = match serde_json::from_str::<PromoteMeta>(&raw) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("boot: corrupt promote metadata (refusing to retire promotion): {err}");
                return Ok(false);
            }
        };
        let current_bin = resolve_link_or_file(&layout.current_bin());
        if Path::new(&meta.release_path) != active_bin {
            // If `bin/current` already points to this healthy `active_bin` but `last-promote.json`
            // holds stale older metadata (e.g., crash window between swap and metadata write),
            // reconcile metadata to record `active_bin` as verified without retiring any newer
            // promotion that `bin/current` points to (`CrashConvergesToVerifiedVersion` +
            // `NoStaleRetirementOfNewerPromotion`).
            if current_bin.as_deref() == Some(active_bin) && !meta.pending_verify {
                let reconciled = PromoteMeta {
                    notify_addr: meta.notify_addr.clone(),
                    release_path: active_bin.display().to_string(),
                    occurrence_id: Some(next_id("prom")),
                    promoted_ms: now_ms(),
                    pending_verify: false,
                    continuation_note: None,
                };
                if let Err(err) = write_json_atomic(&path, &reconciled) {
                    eprintln!(
                        "boot: failed reconciling verified promote metadata (will retry): {err}"
                    );
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        if !meta.pending_verify {
            return Ok(true);
        }
        let occ_key = meta.occurrence_key();
        let receipt_path = state_parent.join(format!(
            ".promote-enqueued-{}.done",
            crate::store::fnv1a_hex(&occ_key)
        ));
        // Deliver any continuation note at most ONCE per promotion occurrence BEFORE clearing
        // `pending_verify`. Even when a receipt marker already exists on disk (e.g. crash between
        // marker write and metadata retirement, or a stale marker paired with a conflicting inbox
        // entry), reconcile the keyed inbox file via idempotent `push_with_key` before retiring
        // `pending_verify` so a conflicting `key-<occ>.json` can never slip past verification.
        if let Some(expected_text) = meta.expected_continuation_text() {
            let receipt_already_valid = match check_promote_receipt(&receipt_path, &occ_key) {
                Ok(valid) => valid,
                Err(err) => {
                    eprintln!(
                        "boot: invalid promotion receipt marker (refusing to retire promotion): {err}"
                    );
                    return Ok(false);
                }
            };
            if let Err(err) = verify_owned_dir_no_symlink(layout.root(), &layout.inbox_dir(), false)
            {
                eprintln!("boot: invalid promotion inbox dir (will retry): {err}");
                return Ok(false);
            }
            let ev = Event::signal(
                occ_key.clone(),
                meta.notify_addr.clone(),
                "promote",
                expected_text,
                now_ms(),
            );
            if let Err(err) = InboxSpool::new(layout.inbox_dir()).push_with_key(&occ_key, &ev) {
                eprintln!(
                    "boot: promotion continuation enqueue/reconciliation failed (will retry): {err}"
                );
                return Ok(false);
            }
            // Persist a durable occurrence-to-payload binding BEFORE clearing `pending_verify` so
            // any competing filename reusing `occ_key` with different content is rejected cleanly
            // without blocking delivery of the genuine continuation signal (R8-03).
            if let Err(err) =
                verify_owned_dir_no_symlink(layout.root(), &layout.prepared_dir(), false)
            {
                eprintln!("boot: invalid promotion prepared dir (will retry): {err}");
                return Ok(false);
            }
            let binding_path = layout.promote_binding_path(&occ_key);
            let binding = serde_json::json!({
                "occurrence_id": occ_key,
                "addr": meta.notify_addr.as_str(),
                "payload_hash": event_payload_hash(&ev),
                "ts_ms": now_ms(),
            });
            if let Err(err) = write_json_atomic(&binding_path, &binding) {
                eprintln!(
                    "boot: failed persisting promotion occurrence binding (will retry): {err}"
                );
                return Ok(false);
            }
            if !receipt_already_valid {
                if let Err(err) =
                    crate::store::write_private_atomic(&receipt_path, occ_key.as_bytes())
                {
                    eprintln!(
                        "boot: failed persisting promotion receipt marker (will retry): {err}"
                    );
                    return Ok(false);
                }
            }
            enqueued_occurrences.insert(occ_key.clone());
        }
        // Re-check occurrence identity under lock before writing retirement (`NoStaleRetirementOfNewerPromotion`).
        let latest = read_regular_file_nofollow(&path)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<PromoteMeta>(&s).ok());
        if latest.as_ref().map(PromoteMeta::occurrence_key).as_deref() != Some(occ_key.as_str()) {
            return Ok(true);
        }
        meta.continuation_note = None;
        meta.pending_verify = false;
        if let Err(err) = write_json_atomic(&path, &meta) {
            eprintln!(
                "boot: failed updating verified promote metadata (will retry with backoff): {err}"
            );
            return Ok(false);
        }
        let _ = fs::remove_file(&receipt_path);
        Ok(true)
    }) {
        Ok(ok) => ok,
        Err(err) => {
            eprintln!("boot: failed acquiring promote lock (will retry): {err}");
            false
        }
    }
}

fn wait_until_exit(
    child: &mut Child,
    stop: &AtomicBool,
    ready_at: Instant,
    min_uptime: Duration,
    layout: &Layout,
    active_bin: &Path,
) -> Option<ExitStatus> {
    let mut verified = false;
    let mut verify_failures = 0u32;
    let mut next_verify_at = ready_at + min_uptime;
    let mut enqueued_occurrences = BTreeSet::new();
    while !stop.load(Ordering::Relaxed) {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        if !verified && Instant::now() >= next_verify_at {
            if mark_promotion_verified(layout, active_bin, &mut enqueued_occurrences) {
                verified = true;
            } else {
                verify_failures = verify_failures.saturating_add(1);
                // Keep retrying with bounded backoff (500ms..5s) so recovery succeeds live once
                // transient inbox/metadata storage faults are repaired, without storming.
                let backoff_ms = 500u64
                    .saturating_mul(1u64 << verify_failures.min(4))
                    .min(5_000);
                next_verify_at = Instant::now() + Duration::from_millis(backoff_ms);
            }
        }
        thread::sleep(Duration::from_millis(80));
    }
    None
}

fn terminate_graceful(child: &mut Child, grace: Duration) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    let _ = signal_pid(child.id(), libc::SIGTERM);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    terminate_immediate(child);
}

fn terminate_immediate(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn snapshot_ring(ring: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&ring.lock().expect("stderr ring lock poisoned")).into_owned()
}

fn attempt_rollback(layout: &Layout, failed_bin: &Path, reason: &str, stderr: &str) -> bool {
    let Ok((prev, notify_addr)) = with_promote_lock(layout, || {
        let promote_meta = read_regular_file_nofollow(&layout.promote_meta_path())
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<PromoteMeta>(&s).ok());
        // Never silently downgrade an already-verified release back to an obsolete `bin/previous`
        // on a transient startup hiccup after routine reloads.
        if let Some(ref meta) = promote_meta {
            if Path::new(&meta.release_path) == failed_bin && !meta.pending_verify {
                eprintln!(
                    "boot: {} already passed health gate; skipping rollback to obsolete previous",
                    failed_bin.display()
                );
                return Err(Error::invalid_input("already verified"));
            }
        }

        let Some(prev) = resolve_link_or_file(&layout.previous_bin()) else {
            return Err(Error::invalid_input("no previous binary"));
        };
        if prev == failed_bin || !prev.exists() {
            return Err(Error::invalid_input("previous missing or identical"));
        }
        let notify_addr = promote_meta
            .map(|m| m.notify_addr)
            .unwrap_or_else(|| Address::system("boot"));
        // Persist rolled-back verified metadata before swapping `bin/current` so the restored
        // release is never left paired with stale pending metadata for `failed_bin`.
        let _ = write_json_atomic(
            &layout.promote_meta_path(),
            &PromoteMeta {
                notify_addr: notify_addr.clone(),
                release_path: prev.display().to_string(),
                occurrence_id: Some(next_id("prom")),
                promoted_ms: now_ms(),
                pending_verify: false,
                continuation_note: None,
            },
        );
        if let Err(err) = replace_symlink_atomic(&layout.current_bin(), &prev) {
            eprintln!("boot: rollback swap failed: {err}");
            return Err(err);
        }
        Ok((prev, notify_addr))
    }) else {
        return false;
    };

    let tail: String = {
        let trimmed = stderr.trim();
        let n = trimmed.chars().count();
        if n <= 3_500 {
            trimmed.to_string()
        } else {
            trimmed.chars().skip(n - 3_500).collect()
        }
    };
    let report = format!(
        "Layer 0 rollback triggered.\nFailed binary: {}\nRestored binary: {}\nReason: {reason}\nStderr:\n{}",
        failed_bin.display(),
        prev.display(),
        if tail.is_empty() { "(no stderr captured)" } else { &tail },
    );
    if let Err(err) = InboxSpool::new(layout.inbox_dir()).push(&Event::signal(
        next_id("rollback"),
        notify_addr,
        "boot",
        report,
        now_ms(),
    )) {
        eprintln!("boot: failed to spool rollback report: {err}");
    }
    eprintln!(
        "boot: rolled back {} -> {}",
        failed_bin.display(),
        prev.display()
    );
    true
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        thread::sleep(
            Duration::from_millis(80).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}
