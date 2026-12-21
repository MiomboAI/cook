//! Time, hashing, `.env` parsing, and atomic `0600`/`0700` filesystem primitives.

use crate::error::{Error, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static ID_SEQ: AtomicU64 = AtomicU64::new(0);

/// Monotonic per-process sequence counter for unique IDs and release names.
#[must_use]
pub(crate) fn next_seq() -> u64 {
    ID_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
pub(super) fn next_temp_seq() -> u64 {
    TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Current Unix timestamp in milliseconds.
#[must_use]
pub fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// Generate a monotonic, process-unique ID.
#[must_use]
pub fn next_id(prefix: &str) -> String {
    let ts = now_ms();
    let pid = std::process::id();
    let seq = next_seq();
    format!("{prefix}-{ts:013}-{pid}-{seq}")
}

/// Format Unix milliseconds as ISO-8601 UTC (`2026-12-05T23:55:00.000Z`).
#[must_use]
pub fn iso_utc(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rem = ms % 86_400_000;
    let hour = (rem / 3_600_000) as u32;
    let minute = (rem % 3_600_000 / 60_000) as u32;
    let second = (rem % 60_000 / 1_000) as u32;
    let millis = (rem % 1_000) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Stable 64-bit FNV-1a digest.
#[must_use]
pub fn fnv1a_u64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Stable 64-bit FNV-1a hex digest for filesystem-safe address filenames.
#[must_use]
pub fn fnv1a_hex(input: &str) -> String {
    format!("{:016x}", fnv1a_u64(input))
}

/// Whether `name` is a safe single lowercase slug (`[a-z0-9_-]+`, non-empty).
#[must_use]
pub fn is_safe_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Canonical filesystem stem for native session IDs (shared by `SessionStore` and `ctl`).
#[must_use]
pub fn sanitize_session_id(session_id: &str) -> String {
    let mapped: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if mapped.is_empty() {
        return "session".to_string();
    }
    if mapped.len() <= 128 {
        return mapped;
    }
    let prefix: String = mapped.chars().take(96).collect();
    format!("{prefix}-{}", fnv1a_hex(session_id))
}

/// Parse a `.env` file into a sorted key-value map without mutating process environment.
///
/// Supports optional leading `export `, ignores blank/comment lines, and strips one matching pair
/// of surrounding single or double quotes.
#[must_use]
pub fn parse_env_file(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed
            .strip_prefix("export ")
            .or_else(|| trimmed.strip_prefix("export\t"))
            .unwrap_or(trimmed)
            .trim();
        let Some((key, rest)) = body.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        let mut val = rest.trim();
        if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            val = &val[1..val.len() - 1];
        }
        out.insert(key.to_string(), val.to_string());
    }
    out
}

/// Internal marker set by `cook boot` on freshly built child environments so edits and
/// deletions in `.env` take effect live without being overwritten by stale loaders.
pub const COOK_ENV_FRESH_VAR: &str = "COOK_ENV_FRESH";

/// Build a child environment from inherited `std::env::vars()` minus `initial_env_keys`, overlaid
/// with freshly parsed `env_path`, pinning `COOK_ROOT` and `COOK_ENV_FRESH=1`.
#[must_use]
pub fn build_fresh_child_env(
    root: &Path,
    env_path: &Path,
    initial_env_keys: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (k, v) in std::env::vars() {
        if k == COOK_ENV_FRESH_VAR || initial_env_keys.contains(&k) {
            continue;
        }
        env.insert(k, v);
    }
    for (k, v) in parse_env_file(env_path) {
        if k != COOK_ENV_FRESH_VAR {
            env.insert(k, v);
        }
    }
    env.insert("COOK_ROOT".into(), root.display().to_string());
    env.insert(COOK_ENV_FRESH_VAR.into(), "1".into());
    env
}

/// Build a `PATH` string with `run_bin` prepended (deduplicated) when `run_bin` exists.
#[must_use]
pub fn build_path_with_shim(run_bin: &Path) -> String {
    let bin_str = run_bin.display().to_string();
    let has_bin = run_bin.is_dir();
    match std::env::var("PATH") {
        Ok(existing) if !existing.is_empty() => {
            if !has_bin || existing.split(':').any(|p| p == bin_str) {
                existing
            } else {
                format!("{bin_str}:{existing}")
            }
        }
        _ if has_bin => bin_str,
        _ => String::new(),
    }
}

/// Return `true` when `path` is an existing regular file with at least one execute bit set.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

/// Create `path` and missing parent directories with mode `0700`.
///
/// # Errors
///
/// Returns an I/O error if directory creation fails.
pub fn create_private_dirs(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|err| Error::io(format!("creating private dir {}", path.display()), err))
}

/// Verify every component of `dir` beneath `root` is a real directory (never a symlink or regular
/// file), without rejecting legitimate OS symlinks above `root` (e.g. `/var` -> `/private/var`).
///
/// # Errors
///
/// Returns an error if any checked component is a symlink, non-directory, inaccessible, or (when
/// `require_exists` is `true`) missing.
pub fn verify_owned_dir_no_symlink(root: &Path, dir: &Path, require_exists: bool) -> Result<()> {
    if let Ok(rel) = dir.strip_prefix(root) {
        let mut cur = root.to_path_buf();
        for comp in rel.components() {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(Error::invalid_input(format!(
                        "storage directory must not be a symlink: {}",
                        cur.display()
                    )));
                }
                Ok(meta) if !meta.file_type().is_dir() => {
                    return Err(Error::invalid_input(format!(
                        "storage path must be a directory: {}",
                        cur.display()
                    )));
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    if require_exists {
                        return Err(Error::io(
                            format!("missing directory {}", cur.display()),
                            err,
                        ));
                    }
                    return Ok(());
                }
                Err(err) => {
                    return Err(Error::io(format!("inspecting {}", cur.display()), err));
                }
            }
        }
        return Ok(());
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(Error::invalid_input(format!(
            "storage directory must not be a symlink: {}",
            dir.display()
        ))),
        Ok(meta) if !meta.file_type().is_dir() => Err(Error::invalid_input(format!(
            "storage path must be a directory: {}",
            dir.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound && !require_exists => Ok(()),
        Err(err) => Err(Error::io(format!("inspecting {}", dir.display()), err)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteDurability {
    Synced,
    Ephemeral,
}

fn write_private_atomic_inner(
    path: &Path,
    bytes: &[u8],
    durability: WriteDurability,
) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => {
            return Err(Error::invalid_input(format!(
                "destination must be a regular file: {}",
                path.display()
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(Error::io(format!("inspecting {}", path.display()), err)),
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        create_private_dirs(parent)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| Error::invalid_input("destination path has no filename"))?;

    let (tmp_path, mut file) = loop {
        let mut tmp_name = OsString::from(".");
        tmp_name.push(name);
        tmp_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let candidate = parent.join(tmp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(Error::io(format!("creating {}", candidate.display()), err)),
        }
    };

    let res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        if durability == WriteDurability::Synced {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&tmp_path, path)?;
        if durability == WriteDurability::Synced {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::io(format!("atomic write {}", path.display()), err));
    }
    Ok(())
}

/// Read UTF-8 text from `path` only if it is an existing regular file (never following symlinks).
///
/// Returns `Ok(None)` when `path` does not exist, `Ok(Some(text))` for a regular file, and an
/// error for symlinks, directories, special files, I/O failures, or invalid UTF-8.
///
/// # Errors
///
/// Returns an error if `path` is not a regular file or cannot be opened/read as UTF-8.
pub fn read_regular_file_nofollow(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io(format!("inspecting {}", path.display()), err)),
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(Error::invalid_input(format!(
                "expected regular file: {}",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io(format!("opening {}", path.display()), err)),
    };
    let meta = file
        .metadata()
        .map_err(|err| Error::io(format!("stat {}", path.display()), err))?;
    if !meta.file_type().is_file() {
        return Err(Error::invalid_input(format!(
            "expected regular file: {}",
            path.display()
        )));
    }
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|err| Error::io(format!("reading {}", path.display()), err))?;
    Ok(Some(content))
}

/// Atomically write `bytes` to `path` with mode `0600` and `fsync` (rejecting symlinks/non-regular files).
///
/// # Errors
///
/// Returns an error if `path` is not a regular file or persistence fails.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_private_atomic_inner(path, bytes, WriteDurability::Synced)
}

/// Atomically write `bytes` to `path` with mode `0600` without `fsync` (for ephemeral runtime snapshots).
///
/// # Errors
///
/// Returns an error if `path` is not a regular file or writing fails.
pub fn write_private_atomic_ephemeral(path: &Path, bytes: &[u8]) -> Result<()> {
    write_private_atomic_inner(path, bytes, WriteDurability::Ephemeral)
}

/// Serialize `value` as pretty JSON and persist durably via [`write_private_atomic`].
///
/// # Errors
///
/// Returns an error if serialization or atomic persistence fails.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_private_atomic(path, &bytes)
}

/// Serialize `value` as compact JSON and persist durably via [`write_private_atomic`].
///
/// # Errors
///
/// Returns an error if serialization or atomic persistence fails.
pub fn write_json_compact_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    write_private_atomic(path, &bytes)
}

/// Serialize `value` as compact JSON and atomically replace `path` without `fsync`
/// (for mid-turn checkpoints superseded by a durable `fsync` at turn completion).
///
/// # Errors
///
/// Returns an error if serialization or atomic replacement fails.
pub fn write_json_compact_atomic_ephemeral<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    write_private_atomic_ephemeral(path, &bytes)
}

/// Serialize `value` as JSON and atomically replace `path` without `fsync` (for transient `run/*.json`).
///
/// # Errors
///
/// Returns an error if serialization or atomic replacement fails.
pub fn write_json_atomic_ephemeral<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    write_private_atomic_ephemeral(path, &bytes)
}

/// Atomically replace a symlink at `link` pointing to `target`.
///
/// # Errors
///
/// Returns an error if symlink creation or rename fails.
pub fn replace_symlink_atomic(link: &Path, target: &Path) -> Result<()> {
    let parent = link
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        create_private_dirs(parent)?;
    }
    let name = link
        .file_name()
        .ok_or_else(|| Error::invalid_input("symlink path has no filename"))?;
    let tmp = loop {
        let mut tmp_name = OsString::from(".");
        tmp_name.push(name);
        tmp_name.push(format!(
            ".{}.{}.lnk",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let candidate = parent.join(tmp_name);
        match std::os::unix::fs::symlink(target, &candidate) {
            Ok(()) => break candidate,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(Error::io(
                    format!("creating symlink {}", candidate.display()),
                    err,
                ))
            }
        }
    };
    if let Err(err) = fs::rename(&tmp, link) {
        let _ = fs::remove_file(&tmp);
        return Err(Error::io(
            format!("swapping symlink {}", link.display()),
            err,
        ));
    }
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// List non-hidden `.json` files in `dir` sorted lexicographically by path.
pub(super) fn list_sorted_json(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::io(format!("reading {}", dir.display()), err)),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            p.extension().is_some_and(|ext| ext == "json")
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    files.sort();
    Ok(files)
}

/// Strip any embedded userinfo, query string, or fragment from an endpoint URL for safe logging/introspection.
#[must_use]
pub fn sanitize_endpoint_url(raw: &str) -> String {
    let no_frag = raw.split('#').next().unwrap_or(raw);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let Some((scheme, rest)) = no_query.split_once("://") else {
        return no_query.to_string();
    };
    let slash = rest.find('/').unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(slash);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    format!("{scheme}://{host_port}{tail}")
}

/// Sanitize an identifier for safe inclusion in spool filenames.
pub(super) fn sanitize_stem(id: &str) -> String {
    let s: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if s.is_empty() {
        fnv1a_hex(id)
    } else {
        s
    }
}
