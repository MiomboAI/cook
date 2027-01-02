//! Lock-free file spools (`inbox/`, `outbox/`, `threads/`, `timers/`) and L2 `EventLog`.

use super::fs::{
    create_private_dirs, fnv1a_hex, iso_utc, list_sorted_json, next_id, next_seq, now_ms,
    read_regular_file_nofollow, sanitize_stem, verify_owned_dir_no_symlink, write_json_atomic,
    write_private_atomic,
};
use super::{Address, Event, EventKind, Outbound, TrustTier};
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Maximum timer delay (7 days).
pub const MAX_TIMER_DELAY_SECS: u64 = 7 * 24 * 60 * 60;
/// Maximum pending timers per instance.
pub const MAX_PENDING_TIMERS: usize = 32;
/// Maximum characters in a timer prompt.
pub const MAX_TIMER_PROMPT_CHARS: usize = 4_000;
const CORRUPT_QUARANTINE_GRACE: Duration = Duration::from_millis(500);

/// Stable POSIX filesystem identity `(st_dev, st_ino)` for verifying spool files and directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    /// Device ID.
    pub dev: u64,
    /// Inode number.
    pub ino: u64,
}

impl FileIdentity {
    /// Extract the `(dev, ino)` identity from filesystem metadata.
    #[must_use]
    pub fn from_meta(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

/// Outcome of verified inbox event retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompleteOutcome {
    /// The exact inbox file was unlinked from the verified inbox directory.
    Removed,
    /// The file was already absent inside the same verified non-symlink inbox directory.
    AlreadyGoneSameDir,
}

/// Outcome of revalidating an already-queued [`SpooledEvent`] immediately before admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevalidateOutcome {
    /// Inbox directory, file inode, and semantic event payload all match the queued snapshot.
    Unchanged,
    /// The inbox file was retracted/deleted inside the same verified inbox directory; discard it.
    Retracted,
    /// The inbox file was replaced, modified in place, or became invalid; discard stale copy and rescan.
    ChangedOrReplaced,
    /// The inbox directory itself is missing, replaced, or symlinked; defer safely.
    InboxUnavailable(String),
}

/// Compare all immutable semantic fields of two [`Event`] values (ignoring regenerated timestamps).
#[must_use]
pub fn events_semantically_equal(a: &Event, b: &Event) -> bool {
    a.id == b.id
        && a.addr == b.addr
        && a.kind == b.kind
        && a.sender == b.sender
        && a.sender_id == b.sender_id
        && a.trust == b.trust
        && a.from_bot == b.from_bot
        && a.ambient == b.ambient
        && a.addressed_to_other == b.addressed_to_other
        && a.text.trim() == b.text.trim()
}

/// Canonical FNV-1a payload hash covering every immutable semantic field of `event` (matching
/// [`events_semantically_equal`] field-for-field).
#[must_use]
pub fn event_payload_hash(event: &Event) -> String {
    let kind_tag = match event.kind {
        EventKind::Message => "msg",
        EventKind::Signal => "sig",
    };
    let trust_tag = event.trust.map_or("", TrustTier::as_str);
    let sender_id = event.sender_id.as_deref().unwrap_or("");
    fnv1a_hex(&format!(
        "{}|{}|{kind_tag}|{}|{}|{trust_tag}|{}|{}|{}|{}",
        event.addr,
        event.id,
        event.sender,
        sender_id,
        event.from_bot,
        event.ambient,
        event.addressed_to_other,
        event.text.trim()
    ))
}

/// Legacy v1 FNV-1a payload hash (6-field format used prior to PR #109) accepted ONLY when
/// reading intact pre-upgrade pending/published receipts so rolling upgrades deliver existing
/// pending replies cleanly without re-execution or quarantine.
#[must_use]
pub fn event_payload_hash_v1(event: &Event) -> String {
    let kind_tag = match event.kind {
        EventKind::Message => "msg",
        EventKind::Signal => "sig",
    };
    fnv1a_hex(&format!(
        "{}|{}|{kind_tag}|{}|{}|{}",
        event.addr,
        event.id,
        event.sender,
        event.ambient,
        event.text.trim()
    ))
}

/// True when `stored` is a non-empty payload hash matching either the current canonical hash or
/// the legacy v1 upgrade-transition hash of `event`.
#[must_use]
pub fn payload_hash_matches(stored: Option<&str>, event: &Event) -> bool {
    let Some(h) = stored else {
        return false;
    };
    h == event_payload_hash(event) || h == event_payload_hash_v1(event)
}

/// One spooled inbound event on disk paired with its file path and filesystem identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpooledEvent {
    /// File path to unlink once processed.
    pub path: PathBuf,
    /// Deserialized event.
    pub event: Event,
    /// `(dev, ino)` of the `state/inbox/` directory when this event was scanned.
    pub inbox_dir_id: Option<FileIdentity>,
    /// `(dev, ino)` of the spooled file when it was scanned.
    pub file_id: Option<FileIdentity>,
}

/// Durable inbound event directory (`state/inbox/`).
#[derive(Debug, Clone)]
pub struct InboxSpool {
    dir: PathBuf,
}

impl InboxSpool {
    /// Open an inbox spool at `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Persist `event` atomically and return its path.
    ///
    /// # Errors
    ///
    /// Returns an error if persistence fails.
    pub fn push(&self, event: &Event) -> Result<PathBuf> {
        let seq = next_seq();
        let pid = std::process::id();
        let filename = format!(
            "{:013}-{:06}-{}-{}.json",
            event.ts_ms,
            seq,
            pid,
            sanitize_stem(&event.id)
        );
        let path = self.dir.join(filename);
        write_json_atomic(&path, event)?;
        Ok(path)
    }

    /// Persist `event` under a deterministic filename derived strictly from `key` so crash-retry
    /// handoffs (e.g. promotion continuation or timer wakes) are genuinely idempotent while pending.
    ///
    /// # Errors
    ///
    /// Returns an error if persistence fails.
    pub fn push_with_key(&self, key: &str, event: &Event) -> Result<PathBuf> {
        let filename = format!("key-{}.json", sanitize_stem(key));
        let path = self.dir.join(filename);
        if let Some(raw) = read_regular_file_nofollow(&path)? {
            let existing = serde_json::from_str::<Event>(&raw).map_err(|e| {
                Error::json(
                    format!("parsing existing keyed inbox entry {}", path.display()),
                    e,
                )
            })?;
            // Validate all immutable semantic fields (allowing only regenerated timestamps).
            if !events_semantically_equal(&existing, event) {
                return Err(Error::msg(format!(
                    "existing keyed inbox entry {} mismatches expected payload for {} on {}",
                    path.display(),
                    event.id,
                    event.addr
                )));
            }
            return Ok(path);
        }
        write_json_atomic(&path, event)?;
        Ok(path)
    }

    /// Load all pending events in chronological filename order.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be listed.
    pub fn scan(&self) -> Result<Vec<SpooledEvent>> {
        self.scan_excluding(&HashSet::new())
    }

    /// Load only newly arrived pending events whose paths are not in `already_seen`.
    /// Corrupt files older than the quarantine grace window are moved to `.corrupt/` once so
    /// malformed payloads cannot cause an infinite poll/log storm.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be listed.
    pub fn scan_excluding(&self, already_seen: &HashSet<PathBuf>) -> Result<Vec<SpooledEvent>> {
        let dir_meta = fs::symlink_metadata(&self.dir).map_err(|err| {
            Error::io(format!("inspecting inbox dir {}", self.dir.display()), err)
        })?;
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            return Err(Error::invalid_input(format!(
                "inbox path must be a real directory: {}",
                self.dir.display()
            )));
        }
        let inbox_dir_id = Some(FileIdentity::from_meta(&dir_meta));
        let mut out = Vec::new();
        for path in list_sorted_json(&self.dir)? {
            if already_seen.contains(&path) {
                continue;
            }
            let file_id = fs::symlink_metadata(&path)
                .ok()
                .filter(|m| m.file_type().is_file())
                .map(|m| FileIdentity::from_meta(&m));
            match fs::read_to_string(&path) {
                Ok(raw) => match serde_json::from_str::<Event>(&raw) {
                    Ok(event) => out.push(SpooledEvent {
                        path,
                        event,
                        inbox_dir_id,
                        file_id,
                    }),
                    Err(err) => {
                        if is_older_than(&path, CORRUPT_QUARANTINE_GRACE) {
                            eprintln!("inbox: quarantining corrupt {} ({err})", path.display());
                            quarantine_corrupt_file(&self.dir, &path);
                        }
                    }
                },
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    if is_older_than(&path, CORRUPT_QUARANTINE_GRACE) {
                        eprintln!("inbox: quarantining unreadable {} ({err})", path.display());
                        quarantine_corrupt_file(&self.dir, &path);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Count pending files in `state/inbox/`.
    #[must_use]
    pub fn count(&self) -> usize {
        list_sorted_json(&self.dir).map(|v| v.len()).unwrap_or(0)
    }

    /// Increment and persist the delivery-attempt counter for `path`, returning the new count (`1` on first attempt).
    #[must_use]
    pub fn record_attempt(&self, path: &Path) -> u32 {
        let Some(sidecar) = attempt_sidecar_path(path) else {
            return 1;
        };
        let prev = fs::read_to_string(&sidecar)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let next = prev.saturating_add(1);
        let _ = write_private_atomic(&sidecar, format!("{next}\n").as_bytes());
        next
    }

    /// Revalidate a queued [`SpooledEvent`] against live disk state immediately before admission.
    ///
    /// Detects retracted files (e.g., synchronously consumed worker notifications), replaced or
    /// in-place edited files (e.g., repaired promotion continuations), and redirected/replaced
    /// inbox directories so stale in-memory queue entries are never exposed to the model.
    #[must_use]
    pub fn revalidate_spooled(&self, root: &Path, spooled: &SpooledEvent) -> RevalidateOutcome {
        if let Err(err) = verify_owned_dir_no_symlink(root, &self.dir, false) {
            return RevalidateOutcome::InboxUnavailable(err.to_string());
        }
        let dir_meta = match fs::symlink_metadata(&self.dir) {
            Ok(m) => m,
            Err(err) => {
                return RevalidateOutcome::InboxUnavailable(format!(
                    "inspecting inbox dir {}: {err}",
                    self.dir.display()
                ));
            }
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            return RevalidateOutcome::InboxUnavailable(format!(
                "inbox path must be a real directory: {}",
                self.dir.display()
            ));
        }
        if let Some(expected_dir) = spooled.inbox_dir_id {
            if FileIdentity::from_meta(&dir_meta) != expected_dir {
                return RevalidateOutcome::InboxUnavailable(format!(
                    "inbox directory {} was replaced since {} was queued",
                    self.dir.display(),
                    spooled.event.id
                ));
            }
        }
        let file_meta = match fs::symlink_metadata(&spooled.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return RevalidateOutcome::Retracted;
            }
            Err(err) => {
                return RevalidateOutcome::InboxUnavailable(format!(
                    "inspecting {}: {err}",
                    spooled.path.display()
                ));
            }
            Ok(m) => m,
        };
        if !file_meta.file_type().is_file() {
            return RevalidateOutcome::ChangedOrReplaced;
        }
        if let Some(expected_file) = spooled.file_id {
            if FileIdentity::from_meta(&file_meta) != expected_file {
                return RevalidateOutcome::ChangedOrReplaced;
            }
        }
        match read_regular_file_nofollow(&spooled.path) {
            Ok(None) => RevalidateOutcome::Retracted,
            Ok(Some(raw)) => match serde_json::from_str::<Event>(&raw) {
                Ok(current) if events_semantically_equal(&current, &spooled.event) => {
                    RevalidateOutcome::Unchanged
                }
                _ => RevalidateOutcome::ChangedOrReplaced,
            },
            Err(_) => RevalidateOutcome::ChangedOrReplaced,
        }
    }

    /// Quarantine an uncertain event into verified non-symlink `state/inbox/.uncertain/`,
    /// checking both the inbox directory identity and file identity before moving.
    ///
    /// # Errors
    ///
    /// Returns an error if `state/inbox` or `state/inbox/.uncertain` contains a symlinked
    /// component below `root`, if the inbox directory or file inode changed, or if renaming fails.
    pub fn quarantine_uncertain_verified(
        &self,
        root: &Path,
        spooled: &SpooledEvent,
    ) -> Result<CompleteOutcome> {
        verify_owned_dir_no_symlink(root, &self.dir, false)?;
        let dir_meta = fs::symlink_metadata(&self.dir).map_err(|err| {
            Error::io(
                format!("verifying inbox directory {}", self.dir.display()),
                err,
            )
        })?;
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            return Err(Error::invalid_input(format!(
                "inbox directory {} is not a real directory",
                self.dir.display()
            )));
        }
        if let Some(expected_dir) = spooled.inbox_dir_id {
            if FileIdentity::from_meta(&dir_meta) != expected_dir {
                return Err(Error::msg(format!(
                    "inbox directory {} was replaced before event {} could be quarantined",
                    self.dir.display(),
                    spooled.event.id
                )));
            }
        }
        let uncertain_dir = self.dir.join(".uncertain");
        match fs::symlink_metadata(&uncertain_dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                create_private_dirs(&uncertain_dir)?;
            }
            Err(err) => {
                return Err(Error::io(
                    format!("inspecting quarantine dir {}", uncertain_dir.display()),
                    err,
                ));
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(Error::invalid_input(format!(
                        "quarantine path {} must be a real directory",
                        uncertain_dir.display()
                    )));
                }
            }
        }
        verify_owned_dir_no_symlink(root, &uncertain_dir, false)?;

        match fs::symlink_metadata(&spooled.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(sidecar) = attempt_sidecar_path(&spooled.path) {
                    let _ = fs::remove_file(sidecar);
                }
                return Ok(CompleteOutcome::AlreadyGoneSameDir);
            }
            Err(err) => {
                return Err(Error::io(
                    format!("inspecting {}", spooled.path.display()),
                    err,
                ));
            }
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(Error::invalid_input(format!(
                        "inbox entry {} is not a regular file",
                        spooled.path.display()
                    )));
                }
                if let Some(expected_file) = spooled.file_id {
                    if FileIdentity::from_meta(&meta) != expected_file {
                        return Err(Error::msg(format!(
                            "inbox entry {} inode changed before quarantine",
                            spooled.path.display()
                        )));
                    }
                }
            }
        }

        let name = spooled.path.file_name().ok_or_else(|| {
            Error::invalid_input(format!("invalid inbox path {}", spooled.path.display()))
        })?;
        let mut dest = uncertain_dir.join(name);
        if fs::symlink_metadata(&dest).is_ok() {
            dest = uncertain_dir.join(format!("{}-{}", next_id("dup"), name.to_string_lossy()));
        }
        fs::rename(&spooled.path, &dest).map_err(|e| {
            Error::io(
                format!("quarantining uncertain event {}", spooled.path.display()),
                e,
            )
        })?;
        if let Some(sidecar) = attempt_sidecar_path(&spooled.path) {
            let _ = fs::remove_file(sidecar);
        }
        Ok(CompleteOutcome::Removed)
    }

    /// Quarantine an event whose prior execution outcome is uncertain (e.g. process stopped after
    /// claiming execution and before persisting a prepared delivery) into `state/inbox/.uncertain/`.
    pub fn quarantine_uncertain(&self, path: &Path) -> Result<()> {
        let uncertain_dir = self.dir.join(".uncertain");
        if let Ok(meta) = fs::symlink_metadata(&uncertain_dir) {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(Error::invalid_input(format!(
                    "quarantine path {} must be a real directory",
                    uncertain_dir.display()
                )));
            }
        } else {
            create_private_dirs(&uncertain_dir)?;
        }
        if let Some(name) = path.file_name() {
            fs::rename(path, uncertain_dir.join(name)).map_err(|e| {
                Error::io(
                    format!("quarantining uncertain event {}", path.display()),
                    e,
                )
            })?;
        }
        if let Some(sidecar) = attempt_sidecar_path(path) {
            let _ = fs::remove_file(sidecar);
        }
        Ok(())
    }

    /// Quarantine a repeatedly failing/poison event into `state/inbox/.poison/` and clean up its attempt marker.
    pub fn quarantine_poison(&self, path: &Path) {
        let poison_dir = self.dir.join(".poison");
        if create_private_dirs(&poison_dir).is_ok() {
            if let Some(name) = path.file_name() {
                let _ = fs::rename(path, poison_dir.join(name));
            }
        }
        if let Some(sidecar) = attempt_sidecar_path(path) {
            let _ = fs::remove_file(sidecar);
        }
    }

    /// Verify that `self.dir` has not been replaced/symlinked since `spooled` was scanned, then
    /// unlink the exact inbox file and its attempt sidecar.
    ///
    /// # Errors
    ///
    /// Returns an error if the inbox directory was replaced or symlinked, if the path points to a
    /// different file inode or non-regular file, or if unlinking fails.
    pub fn try_complete_verified(&self, spooled: &SpooledEvent) -> Result<CompleteOutcome> {
        let dir_meta = fs::symlink_metadata(&self.dir).map_err(|err| {
            Error::io(
                format!("verifying inbox directory {}", self.dir.display()),
                err,
            )
        })?;
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            return Err(Error::invalid_input(format!(
                "inbox directory {} is not a real directory",
                self.dir.display()
            )));
        }
        if let Some(expected_dir) = spooled.inbox_dir_id {
            if FileIdentity::from_meta(&dir_meta) != expected_dir {
                return Err(Error::msg(format!(
                    "inbox directory {} was replaced before event {} could be retired",
                    self.dir.display(),
                    spooled.event.id
                )));
            }
        }
        match fs::symlink_metadata(&spooled.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(sidecar) = attempt_sidecar_path(&spooled.path) {
                    let _ = fs::remove_file(sidecar);
                }
                return Ok(CompleteOutcome::AlreadyGoneSameDir);
            }
            Err(err) => {
                return Err(Error::io(
                    format!("inspecting {}", spooled.path.display()),
                    err,
                ));
            }
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(Error::invalid_input(format!(
                        "inbox entry {} is not a regular file",
                        spooled.path.display()
                    )));
                }
                if let Some(expected_file) = spooled.file_id {
                    if FileIdentity::from_meta(&meta) != expected_file {
                        return Err(Error::msg(format!(
                            "inbox entry {} inode changed before retirement",
                            spooled.path.display()
                        )));
                    }
                }
            }
        }
        match fs::remove_file(&spooled.path) {
            Ok(()) => {
                if let Some(sidecar) = attempt_sidecar_path(&spooled.path) {
                    let _ = fs::remove_file(sidecar);
                }
                Ok(CompleteOutcome::Removed)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(sidecar) = attempt_sidecar_path(&spooled.path) {
                    let _ = fs::remove_file(sidecar);
                }
                Ok(CompleteOutcome::AlreadyGoneSameDir)
            }
            Err(err) => Err(Error::io(
                format!("removing {}", spooled.path.display()),
                err,
            )),
        }
    }

    /// Remove a processed event file and its attempt sidecar, reporting failure if the event file
    /// could not be removed (`NotFound` is treated as already retired).
    ///
    /// # Errors
    ///
    /// Returns an error if unlinking `path` fails for a reason other than `NotFound`.
    pub fn try_complete(&self, path: &Path) -> Result<()> {
        if let Err(err) = fs::remove_file(path) {
            if err.kind() != io::ErrorKind::NotFound {
                return Err(Error::io(format!("removing {}", path.display()), err));
            }
        }
        if let Some(sidecar) = attempt_sidecar_path(path) {
            let _ = fs::remove_file(sidecar);
        }
        Ok(())
    }

    /// Remove a processed event file and its attempt sidecar (ignores `NotFound`).
    pub fn complete(&self, path: &Path) {
        if let Err(err) = self.try_complete(path) {
            eprintln!("inbox: {err}");
        }
    }
}

fn attempt_sidecar_path(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?;
    Some(parent.join(format!(".attempts.{name}")))
}

fn is_older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mtime| mtime.elapsed().ok())
        .is_some_and(|elapsed| elapsed >= age)
}

fn quarantine_corrupt_file(dir: &Path, path: &Path) {
    let quarantine_dir = dir.join(".corrupt");
    if create_private_dirs(&quarantine_dir).is_err() {
        return;
    }
    let Some(name) = path.file_name() else {
        return;
    };
    let dest = quarantine_dir.join(name);
    let _ = fs::rename(path, dest);
}

/// Durable outbound reply spool (`state/outbox/<plugin>/`).
#[derive(Debug, Clone)]
pub struct OutboxSpool {
    root: PathBuf,
}

impl OutboxSpool {
    /// Open an outbox spool rooted at `root`.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Persist an [`Outbound`] reply atomically into `state/outbox/<plugin>/`.
    ///
    /// # Errors
    ///
    /// Returns an error if persistence fails.
    pub fn push(&self, msg: &Outbound) -> Result<PathBuf> {
        let seq = next_seq();
        let pid = std::process::id();
        let dir = self.root.join(msg.addr.plugin());
        let filename = format!(
            "{:013}-{:06}-{}-{}.json",
            msg.ts_ms,
            seq,
            pid,
            sanitize_stem(&msg.id)
        );
        let path = dir.join(filename);
        write_json_atomic(&path, msg)?;
        Ok(path)
    }

    /// Persist a final [`Outbound`] reply under a deterministic filename derived from `msg.id`
    /// so replaying a prepared reply after a crash between outbox write and receipt commit
    /// cannot create duplicate files in `state/outbox/<plugin>/`.
    ///
    /// # Errors
    ///
    /// Returns an error if persistence fails.
    pub fn push_idempotent(&self, msg: &Outbound) -> Result<PathBuf> {
        let dir = self.root.join(msg.addr.plugin());
        let filename = format!("{:013}-idemp-{}.json", msg.ts_ms, sanitize_stem(&msg.id));
        let path = dir.join(filename);
        write_json_atomic(&path, msg)?;
        Ok(path)
    }
}

/// Optional per-thread execution overrides stored on [`ThreadRecord`] (`state/threads/<hash>.json`).
///
/// Every unset field (`None`) inherits the instance default from `.env` or process environment.
/// Credentials are never stored here; alternate providers reference a `.env` variable name via
/// `api_key_env`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadConfig {
    /// Engine override (`"openai-responses"`, `"openai"`, `"anthropic"`, or any `plugins/engines/<name>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Model ID override (passed through verbatim with zero allowlist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Reasoning effort override (`"none"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Provider service tier override (e.g. `"default"`, `"fast"`, `"flex"`, `"priority"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Optional base URL override for native direct-API engines (OpenAI-compat / Anthropic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    /// Optional `.env` variable name supplying the API key for this thread's native direct-API engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Optional 1-hop fallback engine override for this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_engine: Option<String>,
    /// Optional 1-hop fallback model override for this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
    /// Optional 1-hop fallback reasoning effort override for this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_effort: Option<String>,
    /// Working directory (`bash` cwd and repo-local `AGENTS.md`/skill discovery) for this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<PathBuf>,
    /// Default engine for detached `cook ctl workers` spawned from this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_engine: Option<String>,
    /// Default model for detached `cook ctl workers` spawned from this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_model: Option<String>,
    /// Default reasoning effort for detached `cook ctl workers` spawned from this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_effort: Option<String>,
    /// Maximum tool-loop steps per turn (native Rust API engine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_steps: Option<usize>,
    /// Maximum turn wall-clock timeout in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_timeout_secs: Option<u64>,
    /// Maximum output tokens per model request (native Rust API engine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Maximum history character budget before compaction (native Rust API engine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_history_chars: Option<usize>,
    /// Short thread-specific instructions appended to the system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_append: Option<String>,
    /// Run turns statelessly without persisting session history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral: Option<bool>,
    /// Whether to inject `$COOK_ROOT/memory.md` into this thread's system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_memory_md: Option<bool>,
    /// Optional linked parent thread address (e.g. set automatically on `session fork`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_addr: Option<Address>,
    /// Override progressive partial reply streaming for this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

impl ThreadConfig {
    /// Returns `true` when every field is unset (`None`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Collapse an empty config into `None` so untouched threads write zero extra JSON fields.
    #[must_use]
    pub fn into_boxed_option(self) -> Option<Box<Self>> {
        (!self.is_empty()).then(|| Box::new(self))
    }

    /// Names of active thread override fields surfaced in `[Runtime]` (excluding `parent_addr`
    /// and `subagent_*`, which have their own dedicated `[Runtime]` tokens).
    #[must_use]
    pub fn active_override_names(&self) -> Vec<&'static str> {
        let flags: [(&'static str, bool); 15] = [
            ("engine", self.engine.is_some()),
            ("model", self.model.is_some()),
            ("effort", self.effort.is_some()),
            ("service_tier", self.service_tier.is_some()),
            ("api_url", self.api_url.is_some()),
            ("api_key_env", self.api_key_env.is_some()),
            ("workdir", self.workdir.is_some()),
            ("max_tool_steps", self.max_tool_steps.is_some()),
            ("turn_timeout_secs", self.turn_timeout_secs.is_some()),
            ("max_tokens", self.max_tokens.is_some()),
            ("max_history_chars", self.max_history_chars.is_some()),
            ("ephemeral", self.ephemeral.is_some()),
            ("include_memory_md", self.include_memory_md.is_some()),
            ("stream", self.stream.is_some()),
            ("system_append", self.system_append.is_some()),
        ];
        flags
            .into_iter()
            .filter_map(|(name, set)| set.then_some(name))
            .collect()
    }

    /// Validate that `name` is a safe environment variable identifier (never a raw secret value).
    ///
    /// # Errors
    ///
    /// Returns an invalid-input error if `name` is empty or contains disallowed characters.
    pub fn validate_api_key_env(name: &str) -> Result<()> {
        let trimmed = name.trim();
        let mut chars = trimmed.chars();
        let Some(first) = chars.next() else {
            return Err(Error::invalid_input("api_key_env must not be empty"));
        };
        if !(first.is_ascii_uppercase() || first == '_')
            || !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(Error::invalid_input(format!(
                "api_key_env must be an uppercase env var name like OPENAI_API_KEY (never a raw secret), got {trimmed:?}"
            )));
        }
        Ok(())
    }
}

/// Persisted session state for one [`Address`] (`state/threads/<hash>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRecord {
    /// Conversation address.
    pub addr: Address,
    /// Engine session/conversation ID for resuming turns.
    pub session_id: Option<String>,
    /// Last model name reported by the engine plugin, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    /// Unix milliseconds of the last completed turn.
    pub updated_ms: u64,
    /// Optional cumulative + last-turn token/cache/cost telemetry (populated for CLI & API engines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
    /// Monotonic revision bumped by control-plane mutations (`reset`, `compact`, `fork`) so an
    /// active turn never overwrites a mid-turn session change.
    #[serde(default)]
    pub revision: u64,
    /// Engine kind owning `session_id` (e.g. `"openai"`, `"anthropic"`, `"claude"`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// FNV-1a hash of the last system prompt successfully delivered to this session (persisted across restarts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_hash: Option<u64>,
    /// Concise summary of intervening 1-hop fallback turn(s) to inject when the primary session resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_catchup: Option<String>,
    /// Optional per-thread overrides (boxed so default threads pay only 8 bytes on the stack).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Box<ThreadConfig>>,
}

/// Per-address conversation store (`state/threads/`).
#[derive(Debug, Clone)]
pub struct ThreadStore {
    dir: PathBuf,
}

impl ThreadStore {
    /// Open a thread store rooted at `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Deterministic JSON path for `addr`.
    #[must_use]
    pub fn path_for(&self, addr: &Address) -> PathBuf {
        self.dir.join(format!("{}.json", fnv1a_hex(addr.as_str())))
    }

    /// Latest reply path for `system:*` addresses without an external comms plugin.
    #[must_use]
    pub fn last_reply_path(&self, addr: &Address) -> PathBuf {
        self.dir
            .join(format!("{}.last_reply.txt", fnv1a_hex(addr.as_str())))
    }

    /// Load an existing thread record, or `None` for a new conversation.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn load(&self, addr: &Address) -> Result<Option<ThreadRecord>> {
        let path = self.path_for(addr);
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|err| Error::json(format!("parsing {}", path.display()), err)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(Error::io(format!("reading {}", path.display()), err)),
        }
    }

    /// Persist `record` atomically under a brief cross-process thread lock.
    ///
    /// # Errors
    ///
    /// Returns an error if writing fails.
    pub fn save(&self, record: &ThreadRecord) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join(".lock"))?;
        write_json_atomic(&self.path_for(&record.addr), record)
    }

    /// Save `record` only if the current on-disk revision still matches `expected_rev`.
    /// Returns `Ok(true)` if saved or `Ok(false)` if another operation bumped the revision.
    ///
    /// # Errors
    ///
    /// Returns an error if locking, reading, or writing fails.
    pub fn save_if_revision(&self, record: &ThreadRecord, expected_rev: u64) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join(".lock"))?;
        let cur_rev = self.load(&record.addr)?.map_or(0, |r| r.revision);
        if cur_rev != expected_rev {
            return Ok(false);
        }
        write_json_atomic(&self.path_for(&record.addr), record)?;
        Ok(true)
    }

    /// Save turn completion state only if `revision` still matches `expected_rev`, preserving
    /// whatever `config` is currently on disk so a mid-turn `session config` update (including
    /// agent self-configuration) is never clobbered when the active turn finishes.
    ///
    /// # Errors
    ///
    /// Returns an error if locking, reading, or writing fails.
    pub fn save_turn_if_revision(
        &self,
        record: &mut ThreadRecord,
        expected_rev: u64,
    ) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join(".lock"))?;
        let current = self.load(&record.addr)?;
        let cur_rev = current.as_ref().map_or(0, |r| r.revision);
        if cur_rev != expected_rev {
            return Ok(false);
        }
        record.config = current.and_then(|r| r.config);
        write_json_atomic(&self.path_for(&record.addr), record)?;
        Ok(true)
    }

    /// Atomically mutate only `config` on `addr` under the thread store lock without altering
    /// `session_id` or bumping `revision` (so an in-flight turn can still finish cleanly while
    /// the new settings take effect on the very next turn).
    ///
    /// # Errors
    ///
    /// Returns an error if locking, reading, validation inside `mutate`, or writing fails.
    pub fn update_config<F>(&self, addr: &Address, mutate: F) -> Result<ThreadRecord>
    where
        F: FnOnce(&mut ThreadConfig) -> Result<()>,
    {
        let _lock = crate::store::FileLock::acquire(&self.dir.join(".lock"))?;
        let mut record = self.load(addr)?.unwrap_or_else(|| ThreadRecord {
            addr: addr.clone(),
            session_id: None,
            last_model: None,
            updated_ms: now_ms(),
            usage: None,
            revision: 0,
            engine: None,
            prompt_hash: None,
            fallback_catchup: None,
            config: None,
        });
        let mut cfg = record
            .config
            .take()
            .map_or_else(ThreadConfig::default, |b| *b);
        mutate(&mut cfg)?;
        record.config = cfg.into_boxed_option();
        record.updated_ms = now_ms();
        write_json_atomic(&self.path_for(addr), &record)?;
        Ok(record)
    }

    /// Drop the engine session for `addr` so its next turn starts a fresh conversation
    /// (re-sending `identity.md` + system prompt). Keeps `last_model` and `config`; clears usage and `prompt_hash`.
    /// Returns the previous session ID, if any.
    ///
    /// # Errors
    ///
    /// Returns an error if the existing record cannot be read or the new one cannot be written.
    pub fn reset_session(&self, addr: &Address) -> Result<Option<String>> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join(".lock"))?;
        let prev = self.load(addr)?;
        let previous_sid = prev.as_ref().and_then(|r| r.session_id.clone());
        let next_rev = prev.as_ref().map_or(1, |r| r.revision.saturating_add(1));
        let prev_model = prev.as_ref().and_then(|r| r.last_model.clone());
        let prev_engine = prev.as_ref().and_then(|r| r.engine.clone());
        let prev_config = prev.and_then(|r| r.config);
        write_json_atomic(
            &self.path_for(addr),
            &ThreadRecord {
                addr: addr.clone(),
                session_id: None,
                last_model: prev_model,
                updated_ms: now_ms(),
                usage: None,
                revision: next_rev,
                engine: prev_engine,
                prompt_hash: None,
                fallback_catchup: None,
                config: prev_config,
            },
        )?;
        Ok(previous_sid)
    }

    /// Count stored threads on disk.
    #[must_use]
    pub fn count(&self) -> usize {
        list_sorted_json(&self.dir).map(|v| v.len()).unwrap_or(0)
    }

    /// List all stored thread records sorted by most recently updated first.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be read.
    pub fn list(&self) -> Result<Vec<ThreadRecord>> {
        let mut out = Vec::new();
        for path in list_sorted_json(&self.dir)? {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(rec) = serde_json::from_str::<ThreadRecord>(&raw) {
                    out.push(rec);
                }
            }
        }
        out.sort_by(|a, b| {
            b.updated_ms
                .cmp(&a.updated_ms)
                .then_with(|| a.addr.cmp(&b.addr))
        });
        Ok(out)
    }
}

/// One durable wake-up timer stored as its own file in `state/timers/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerEntry {
    /// Unique timer identifier.
    pub id: String,
    /// Conversation address to wake up.
    pub addr: Address,
    /// Prompt delivered as a wake-up signal.
    pub prompt: String,
    /// Unix milliseconds when this timer fires.
    pub fire_at_ms: u64,
    /// Unix milliseconds when scheduled.
    pub created_ms: u64,
    /// Optional recurrence interval in seconds (`None` = one-shot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<u64>,
}

/// Lock-free one-file-per-timer store (`state/timers/<fire_at_ms>-<id>.json`).
#[derive(Debug, Clone)]
pub struct TimerStore {
    dir: PathBuf,
}

impl TimerStore {
    /// Open a timer store rooted at `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Count pending timer files without reading or parsing their JSON bodies.
    #[must_use]
    pub fn count(&self) -> usize {
        list_sorted_json(&self.dir).map(|v| v.len()).unwrap_or(0)
    }

    /// Earliest scheduled `fire_at_ms` parsed from sorted timer filenames, if any.
    #[must_use]
    pub fn next_fire_at_ms(&self) -> Option<u64> {
        list_sorted_json(&self.dir)
            .ok()?
            .into_iter()
            .find_map(|p| parse_timer_filename_ts(&p))
    }

    /// List all pending timers sorted by `(fire_at_ms, created_ms)`.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be listed.
    pub fn list(&self) -> Result<Vec<TimerEntry>> {
        let mut timers = Vec::new();
        for path in list_sorted_json(&self.dir)? {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(entry) = serde_json::from_str::<TimerEntry>(&raw) {
                    timers.push(entry);
                }
            }
        }
        timers.sort_by_key(|t| (t.fire_at_ms, t.created_ms));
        Ok(timers)
    }

    /// Validate and atomically create a new one-shot wake-up file.
    ///
    /// # Errors
    ///
    /// Returns an error if arguments are out of range, the pending cap is reached, or I/O fails.
    pub fn schedule(
        &self,
        addr: Address,
        delay_secs: u64,
        prompt: &str,
        now: u64,
    ) -> Result<TimerEntry> {
        self.schedule_with_interval(addr, delay_secs, None, prompt, now)
    }

    /// Validate and atomically create a one-shot or recurring (`interval_secs = Some(s)`) wake-up file.
    ///
    /// # Errors
    ///
    /// Returns an error if arguments are out of range, the pending cap is reached, or I/O fails.
    pub fn schedule_with_interval(
        &self,
        addr: Address,
        delay_secs: u64,
        interval_secs: Option<u64>,
        prompt: &str,
        now: u64,
    ) -> Result<TimerEntry> {
        if !(1..=MAX_TIMER_DELAY_SECS).contains(&delay_secs) {
            return Err(Error::invalid_input(format!(
                "delay_secs must be between 1 and {MAX_TIMER_DELAY_SECS}"
            )));
        }
        if let Some(every) = interval_secs {
            if !(1..=MAX_TIMER_DELAY_SECS).contains(&every) {
                return Err(Error::invalid_input(format!(
                    "interval_secs must be between 1 and {MAX_TIMER_DELAY_SECS}"
                )));
            }
        }
        let prompt = prompt.trim();
        if prompt.is_empty() || prompt.chars().count() > MAX_TIMER_PROMPT_CHARS {
            return Err(Error::invalid_input(format!(
                "prompt must be non-empty and at most {MAX_TIMER_PROMPT_CHARS} chars"
            )));
        }
        if self.count() >= MAX_PENDING_TIMERS {
            return Err(Error::msg(format!(
                "at most {MAX_PENDING_TIMERS} timers may be pending"
            )));
        }
        let fire_at_ms = delay_secs
            .checked_mul(1_000)
            .and_then(|ms| now.checked_add(ms))
            .ok_or_else(|| Error::invalid_input("timer timestamp overflow"))?;
        let entry = TimerEntry {
            id: next_id("tmr"),
            addr,
            prompt: prompt.to_string(),
            fire_at_ms,
            created_ms: now,
            interval_secs,
        };
        let path = self
            .dir
            .join(format!("{:013}-{}.json", entry.fire_at_ms, entry.id));
        write_json_atomic(&path, &entry)?;
        Ok(entry)
    }

    /// List all due timer files (`fire_at_ms <= now`) using filename timestamps to skip future files.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be listed.
    pub fn list_due(&self, now: u64) -> Result<Vec<(PathBuf, TimerEntry)>> {
        let mut due = Vec::new();
        for path in list_sorted_json(&self.dir)? {
            if let Some(prefix_ts) = parse_timer_filename_ts(&path) {
                if prefix_ts > now {
                    break;
                }
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(entry) = serde_json::from_str::<TimerEntry>(&raw) else {
                continue;
            };
            if entry.fire_at_ms <= now {
                due.push((path, entry));
            }
        }
        Ok(due)
    }

    /// Recover any `.claiming-<pid>-<seq>-<orig>` timer files left behind by a crashed kernel.
    /// Serialized under `.timers.lock` alongside `claim`, `finish_fired`, and `cancel` so a
    /// restarting kernel cannot race a locked `cancel()` and resurrect a cancelled recurring timer
    /// (`RecurringTimer.tla` / `NoResurrectionAfterCancel`).
    /// If a newer successor file for the same timer ID already exists on disk (crash occurred
    /// between writing the successor and removing the claim), drops the stale claim instead of
    /// resurrecting a duplicate predecessor.
    #[must_use]
    pub fn recover_abandoned_claims(&self) -> usize {
        if !self.dir.exists() {
            return 0;
        }
        self.with_lock(|| {
            let Ok(entries) = fs::read_dir(&self.dir) else {
                return Ok(0);
            };
            let mut active_max_fire: HashMap<String, u64> = HashMap::new();
            if let Ok(active_files) = list_sorted_json(&self.dir) {
                for p in active_files {
                    if let Ok(raw) = fs::read_to_string(&p) {
                        if let Ok(e) = serde_json::from_str::<TimerEntry>(&raw) {
                            let slot = active_max_fire.entry(e.id).or_insert(0);
                            *slot = (*slot).max(e.fire_at_ms);
                        }
                    }
                }
            }
            let mut recovered = 0usize;
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(rest) = name.strip_prefix(".claiming-") else {
                    continue;
                };
                let mut parts = rest.splitn(3, '-');
                let (_pid, _seq, orig) = match (parts.next(), parts.next(), parts.next()) {
                    (Some(p), Some(s), Some(o))
                        if !p.is_empty() && !s.is_empty() && o.ends_with(".json") =>
                    {
                        (p, s, o)
                    }
                    _ => continue,
                };
                if let Ok(raw) = fs::read_to_string(&path) {
                    if let Ok(claimed_entry) = serde_json::from_str::<TimerEntry>(&raw) {
                        if active_max_fire
                            .get(&claimed_entry.id)
                            .is_some_and(|&max_fire| max_fire > claimed_entry.fire_at_ms)
                        {
                            let _ = fs::remove_file(&path);
                            continue;
                        }
                    }
                }
                let target = self.dir.join(orig);
                if !target.exists() && fs::rename(&path, &target).is_ok() {
                    recovered += 1;
                }
            }
            Ok(recovered)
        })
        .unwrap_or(0)
    }

    /// Execute `f` while holding an exclusive advisory lock on `state/timers/.timers.lock`
    /// so `claim`, `finish_fired`, and `cancel` serialize cleanly across processes and threads.
    fn with_lock<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        use std::os::fd::AsRawFd;
        create_private_dirs(&self.dir)?;
        let lock_path = self.dir.join(".timers.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|err| Error::io(format!("opening timer lock {}", lock_path.display()), err))?;
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(Error::io(
                format!("locking timer store {}", lock_path.display()),
                io::Error::last_os_error(),
            ));
        }
        let res = f();
        let _ = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
        res
    }

    /// Atomically claim `path` via hidden-file rename before delivering/rescheduling.
    ///
    /// Returns `Ok(None)` if the timer was already cancelled or claimed by another worker
    /// (preventing recurring timer resurrection), or `Ok(Some(claim_path))` when owned by caller.
    ///
    /// # Errors
    ///
    /// Returns an I/O error on unexpected filesystem failures other than `NotFound`.
    pub fn claim(&self, path: &Path) -> Result<Option<PathBuf>> {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Ok(None);
        };
        self.with_lock(|| {
            let claimed = self.dir.join(format!(
                ".claiming-{}-{}-{name}",
                std::process::id(),
                next_seq()
            ));
            match fs::rename(path, &claimed) {
                Ok(()) => Ok(Some(claimed)),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(Error::io(format!("claiming timer {}", path.display()), err)),
            }
        })
    }

    /// Complete a fired (or claimed) timer: reschedules recurring timers on a deterministic
    /// cadence anchored to `entry.fire_at_ms` (skipping any missed slots <= `now`) before unlinking `path`.
    ///
    /// If `cancel(entry.id)` removed the claimed file while this timer was firing, skips
    /// rescheduling so an acknowledged cancellation is never resurrected.
    ///
    /// # Errors
    ///
    /// Returns an error if rescheduling a recurring timer fails.
    pub fn finish_fired(&self, path: &Path, entry: &TimerEntry, now: u64) -> Result<()> {
        self.with_lock(|| {
            // If `cancel()` removed the claimed file while this firing was in flight, abort
            // rescheduling so an acknowledged cancellation cannot be undone.
            if !path.exists() {
                return Ok(());
            }
            if let Some(every) = entry.interval_secs.filter(|&s| s > 0) {
                let step_ms = every.saturating_mul(1_000);
                let mut next_fire = entry.fire_at_ms.saturating_add(step_ms);
                if next_fire <= now {
                    let behind = now.saturating_sub(entry.fire_at_ms);
                    let hops = (behind / step_ms).saturating_add(1);
                    next_fire = entry
                        .fire_at_ms
                        .saturating_add(hops.saturating_mul(step_ms));
                }
                let next_entry = TimerEntry {
                    fire_at_ms: next_fire,
                    ..entry.clone()
                };
                let next_path = self.dir.join(format!(
                    "{:013}-{}.json",
                    next_entry.fire_at_ms, next_entry.id
                ));
                write_json_atomic(&next_path, &next_entry)?;
            }
            if let Err(err) = fs::remove_file(path) {
                if err.kind() != io::ErrorKind::NotFound {
                    return Err(Error::io(
                        format!("removing fired timer {}", path.display()),
                        err,
                    ));
                }
            }
            Ok(())
        })
    }

    /// Atomically claim and return all timers with `fire_at_ms <= now`.
    /// Recurring timers (`interval_secs = Some(s)`) are atomically rescheduled only when claimed.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory cannot be listed.
    pub fn pop_due(&self, now: u64) -> Result<Vec<TimerEntry>> {
        let mut due = Vec::new();
        for (path, entry) in self.list_due(now)? {
            let Ok(Some(claimed)) = self.claim(&path) else {
                continue;
            };
            if self.finish_fired(&claimed, &entry, now).is_ok() {
                due.push(entry);
            }
        }
        Ok(due)
    }

    /// Cancel all pending and in-flight `.claiming-` timer files whose parsed `entry.id` equals `id`.
    /// Returns `true` if at least one matching timer file was removed.
    ///
    /// # Errors
    ///
    /// Returns an error if listing or removing fails.
    pub fn cancel(&self, id: &str) -> Result<bool> {
        if !self.dir.exists() {
            return Ok(false);
        }
        self.with_lock(|| {
            let mut removed = false;
            let entries = fs::read_dir(&self.dir).map_err(|err| {
                Error::io(format!("reading timers dir {}", self.dir.display()), err)
            })?;
            for de in entries {
                let de = de.map_err(|err| {
                    Error::io(format!("iterating timers dir {}", self.dir.display()), err)
                })?;
                let path = de.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.ends_with(".json") {
                    continue;
                }
                let matches_id = match fs::read_to_string(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<TimerEntry>(&raw).ok())
                {
                    Some(e) => e.id == id,
                    None => {
                        // Corrupt/unreadable file fallback: match exact stem after the timestamp
                        // prefix (never a partial suffix like `-0.json` matching `rec-0`).
                        let base = if let Some(rest) = name.strip_prefix(".claiming-") {
                            rest.splitn(3, '-').nth(2).unwrap_or(name)
                        } else {
                            name
                        };
                        base.strip_suffix(".json")
                            .and_then(|stem| stem.split_once('-'))
                            .is_some_and(|(_, tail)| tail == id)
                    }
                };
                if matches_id {
                    match fs::remove_file(&path) {
                        Ok(()) => removed = true,
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                        Err(err) => {
                            return Err(Error::io(
                                format!("cancelling timer {}", path.display()),
                                err,
                            ));
                        }
                    }
                }
            }
            Ok(removed)
        })
    }
}

fn parse_timer_filename_ts(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let (prefix, _) = name.split_once('-')?;
    prefix.parse::<u64>().ok()
}

/// Maximum tail window scanned when loading recent thread history across session rollovers.
const RECENT_ADDR_TAIL_BYTES: u64 = 256 * 1024;
/// Canonical outbound reply written on explicit user `/reset` (marks a clean-slate boundary).
pub const EXPLICIT_RESET_REPLY: &str =
    "Session reset. Your next message starts a fresh conversation.";

/// Direction of an immutable L2 [`MemoryRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogDirection {
    /// Inbound user/bot message or system signal.
    In,
    /// Outbound agent reply.
    Out,
}

/// One verbatim record appended to the L2 immutable event log (`state/memory/events.jsonl`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRecord {
    /// Monotonic 1-based sequence number across the agent's lifetime.
    pub seq: u64,
    /// Unix timestamp in milliseconds.
    pub ts_ms: u64,
    /// ISO-8601 UTC timestamp for human and SQL readability.
    pub iso_utc: String,
    /// Conversation address.
    pub addr: Address,
    /// Direction (`in` or `out`).
    pub direction: LogDirection,
    /// Event kind (`message` or `signal`).
    pub kind: EventKind,
    /// Sender identifier (`derek`, `agent`, `timer`, `boot`, etc.).
    pub sender: String,
    /// Optional locally verified sender trust tier (`owner` > `lead` > `peer` > `external`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<TrustTier>,
    /// Optional causal inbound event ID that triggered this record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    /// Engine session ID active for this turn, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Model reported by the engine plugin, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional structured control operation marker (e.g. `"reset"` on authorized `/reset`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// Verbatim message text (never summarized or truncated at ingest).
    pub text: String,
}

#[derive(Serialize)]
struct BorrowedMemoryRecord<'a> {
    seq: u64,
    ts_ms: u64,
    iso_utc: &'a str,
    addr: &'a Address,
    direction: LogDirection,
    kind: EventKind,
    sender: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    trust: Option<TrustTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    op: Option<&'a str>,
    text: &'a str,
}

#[derive(Debug)]
struct EventLogState {
    next_seq: u64,
    file: Option<File>,
}

/// Append-only L2 verbatim event log (`state/memory/events.jsonl`) with monotonic sequence IDs.
#[derive(Debug)]
pub struct EventLog {
    path: PathBuf,
    state: Mutex<EventLogState>,
}

/// Borrowed fields passed to [`EventLog::append`].
#[derive(Debug, Clone, Copy)]
pub struct NewMemoryEntry<'a> {
    /// Conversation address.
    pub addr: &'a Address,
    /// Direction (`in` or `out`).
    pub direction: LogDirection,
    /// Event kind (`message` or `signal`).
    pub kind: EventKind,
    /// Sender identifier.
    pub sender: &'a str,
    /// Optional locally verified sender trust tier.
    pub trust: Option<TrustTier>,
    /// Optional causal inbound event ID.
    pub event_id: Option<&'a str>,
    /// Active engine session ID, if known.
    pub session_id: Option<&'a str>,
    /// Model name reported by the engine, if known.
    pub model: Option<&'a str>,
    /// Optional structured control operation marker (e.g. `"reset"`).
    pub op: Option<&'a str>,
    /// Verbatim message text.
    pub text: &'a str,
    /// Unix timestamp in milliseconds.
    pub ts_ms: u64,
}

impl EventLog {
    /// Open or create an immutable event log at `path`, resuming sequence numbers in O(1) RAM
    /// by reading only the tail of the file.
    #[must_use]
    pub fn open(path: PathBuf) -> Self {
        let last_seq = read_last_event_seq(&path).unwrap_or(0);
        Self {
            path,
            state: Mutex::new(EventLogState {
                next_seq: last_seq + 1,
                file: None,
            }),
        }
    }

    /// Highest `seq` persisted in the event log (0 if empty or missing).
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        let guard = self.state.lock().expect("event log lock poisoned");
        guard.next_seq.saturating_sub(1)
    }

    /// Append one verbatim record atomically as a single JSONL line (`0600`) and return its `seq`.
    ///
    /// # Errors
    ///
    /// Returns an error if the parent directory or log file cannot be opened or written.
    pub fn append(&self, entry: NewMemoryEntry<'_>) -> Result<u64> {
        let mut guard = self.state.lock().expect("event log lock poisoned");
        if guard.file.is_none() {
            if let Some(parent) = self.path.parent() {
                if !parent.is_dir() {
                    create_private_dirs(parent)?;
                }
            }
            if let Ok(meta) = fs::symlink_metadata(&self.path) {
                if !meta.file_type().is_file() {
                    return Err(Error::invalid_input(format!(
                        "event log must be a regular file: {}",
                        self.path.display()
                    )));
                }
            }
            let needs_leading_newline = fs::File::open(&self.path)
                .ok()
                .and_then(|mut f| {
                    let len = f.metadata().ok()?.len();
                    if len == 0 {
                        return Some(false);
                    }
                    f.seek(SeekFrom::End(-1)).ok()?;
                    let mut last = [0u8; 1];
                    f.read_exact(&mut last).ok()?;
                    Some(last[0] != b'\n')
                })
                .unwrap_or(false);
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&self.path)
                .map_err(|err| {
                    Error::io(format!("opening event log {}", self.path.display()), err)
                })?;
            if needs_leading_newline {
                let _ = file.write_all(b"\n");
            }
            guard.file = Some(file);
        }

        let seq = guard.next_seq;
        let iso = iso_utc(entry.ts_ms);
        let record = BorrowedMemoryRecord {
            seq,
            ts_ms: entry.ts_ms,
            iso_utc: &iso,
            addr: entry.addr,
            direction: entry.direction,
            kind: entry.kind,
            sender: entry.sender,
            trust: entry.trust,
            event_id: entry.event_id,
            session_id: entry.session_id,
            model: entry.model,
            op: entry.op,
            text: entry.text,
        };
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');

        let file = guard.file.as_mut().expect("event log file opened");
        if let Err(err) = file.write_all(&line).and_then(|()| file.sync_data()) {
            guard.file = None;
            // Reconcile tail after an ambiguous write/sync failure so a visible line on disk
            // never causes a sequence collision on the next append.
            if let Some(disk_last) = read_last_event_seq(&self.path) {
                if disk_last >= guard.next_seq {
                    guard.next_seq = disk_last + 1;
                }
            }
            return Err(Error::io(
                format!("appending event log {}", self.path.display()),
                err,
            ));
        }
        guard.next_seq = seq + 1;
        Ok(seq)
    }

    /// Read up to `max_records` recent records for `addr` by scanning backward from EOF in bounded
    /// memory (`<= 256 KiB`), returning them in chronological order.
    ///
    /// Stops immediately at any explicit user `/reset` boundary so manual `/reset` always starts a
    /// genuine clean slate, while programmatic `ctl session reset`, engine switches, stale CLI
    /// session recovery, and 1-hop failover carry seamless thread continuity.
    #[must_use]
    pub fn recent_for_addr(
        &self,
        addr: &Address,
        max_records: usize,
        exclude_seq: Option<u64>,
    ) -> Vec<MemoryRecord> {
        if max_records == 0 {
            return Vec::new();
        }
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        let Ok(meta) = file.metadata() else {
            return Vec::new();
        };
        let len = meta.len();
        if len == 0 {
            return Vec::new();
        }
        let start = len.saturating_sub(RECENT_ADDR_TAIL_BYTES);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&buf);
        let slice = if start > 0 {
            match text.find('\n') {
                Some(idx) => &text[idx + 1..],
                None => return Vec::new(),
            }
        } else {
            text.as_ref()
        };

        let mut collected = Vec::with_capacity(max_records.min(16));
        for raw_line in slice.lines().rev() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(rec) = serde_json::from_str::<MemoryRecord>(trimmed) else {
                continue;
            };
            if rec.addr != *addr {
                continue;
            }
            if exclude_seq == Some(rec.seq) {
                continue;
            }
            let body = rec.text.trim();
            // Stop ONLY at an authorized accepted `/reset` boundary (typed `op == "reset"`, with
            // exact-phrase fallback for historical pre-typed logs); rejected/unauthorized inbound
            // `/reset` attempts never wipe thread continuity.
            if rec.op.as_deref() == Some("reset")
                || (rec.direction == LogDirection::Out && body == EXPLICIT_RESET_REPLY)
            {
                break;
            }
            if rec.kind == EventKind::Signal && rec.sender == "heartbeat" {
                continue;
            }
            if rec.direction == LogDirection::Out
                && (body.is_empty() || body.starts_with("(turn failed:"))
            {
                continue;
            }
            collected.push(rec);
            if collected.len() >= max_records {
                break;
            }
        }
        collected.reverse();
        collected
    }
}

/// Read the last valid `seq` from a JSONL event log in O(1) memory by seeking backward from EOF.
fn read_last_event_seq(path: &Path) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let mut window: u64 = 64 * 1024;
    loop {
        let start = len.saturating_sub(window);
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let slice = if start > 0 {
            match text.find('\n') {
                Some(idx) => &text[idx + 1..],
                None => {
                    if window >= len {
                        return None;
                    }
                    window = window.saturating_mul(2).min(len);
                    continue;
                }
            }
        } else {
            text.as_ref()
        };
        if let Some(seq) = slice.lines().rev().find_map(|l| {
            let t = l.trim();
            if t.is_empty() {
                return None;
            }
            serde_json::from_str::<Value>(t)
                .ok()
                .and_then(|v| v.get("seq").and_then(Value::as_u64))
        }) {
            return Some(seq);
        }
        if start == 0 {
            return None;
        }
        window = window.saturating_mul(2).min(len);
    }
}
