"""Headless CLI / shell and interactive PTY execution runners for `plugins/workers/ctl`."""

from __future__ import annotations

import errno
import fcntl
import json
import os
import pty
import re
import selectors
import signal
import struct
import subprocess
import termios
import threading
import time
from pathlib import Path
from typing import Any, Callable

from cook_plugin import (
    DirWatcher,
    atomic_write_json,
    claim_worker_blocked_notice,
    ensure_private_dir,
    now_ms,
    push_signal,
    release_worker_blocked_notice,
)

ANSI_CSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
ANSI_OSC_RE = re.compile(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
ANSI_ESC_RE = re.compile(r"\x1b[@-Z\\-_]")
MAX_CAPTURED_BYTES = 4 * 1024 * 1024


def strip_ansi(text: str) -> str:
    text = ANSI_ESC_RE.sub("", ANSI_CSI_RE.sub("", ANSI_OSC_RE.sub("", text))).replace("\r\n", "\n")
    return "\n".join(
        ([p for p in line.split("\r") if p][-1] if any(line.split("\r")) else "") if "\r" in line else line
        for line in text.split("\n")
    )


def parse_engine_stdout(raw: str, fallback_session: str | None, *, truncated: bool = False) -> dict[str, Any]:
    trimmed = raw.strip()
    for line in reversed(trimmed.splitlines()):
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            val = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(val, dict) and isinstance(val.get("response"), str):
            return {
                "response": val["response"],
                "outcome": val.get("outcome"),
                "has_outcome": "outcome" in val,
                "parse_ok": True,
                "session_id": val.get("session_id") or fallback_session,
                "served_model": val.get("served_model"),
                "usage": val.get("usage") if isinstance(val.get("usage"), dict) else None,
            }
    if truncated:
        return {
            "response": "",
            "outcome": "failed",
            "has_outcome": True,
            "parse_ok": False,
            "parse_truncated": True,
            "session_id": fallback_session,
            "served_model": None,
            "usage": None,
        }
    return {
        "response": trimmed,
        "outcome": None,
        "has_outcome": False,
        "parse_ok": False,
        "session_id": fallback_session,
        "served_model": None,
        "usage": None,
    }


def evaluate_worker_result(
    engine: str,
    rc: int,
    parsed: dict[str, Any],
    stderr_text: str = "",
) -> tuple[bool, str, str | None]:
    """Single positive success predicate shared by detached `_run_worker` and sync `workers run`."""
    if engine in ("shell", "pty"):
        if rc == 0:
            return True, "completed", None
        err = stderr_text[-1000:] if stderr_text else f"{engine} exited with status {rc}"
        return False, "failed", err

    has_outcome = bool(parsed["has_outcome"]) if "has_outcome" in parsed else ("outcome" in parsed)
    raw_outcome = parsed.get("outcome")
    turn_outcome = (
        raw_outcome.strip().lower()
        if isinstance(raw_outcome, str) and raw_outcome.strip()
        else None
    )
    parse_truncated = bool(parsed.get("parse_truncated"))
    parse_ok = bool(parsed.get("parse_ok"))
    if parse_truncated:
        return False, "failed", "structured engine stdout exceeded capture buffer and was truncated"
    if rc != 0:
        err = stderr_text[-1000:] if stderr_text else f"engine exited with status {rc}"
        return False, turn_outcome or "failed", err
    if not parse_ok:
        return False, "failed", "engine exited 0 without a valid structured JSON response envelope"
    if has_outcome:
        if not isinstance(raw_outcome, str) or not raw_outcome.strip():
            return False, "failed", f"engine returned invalid non-string/empty outcome={raw_outcome!r}"
        if turn_outcome != "completed":
            return False, turn_outcome, f"turn ended with outcome={turn_outcome}"
    return True, "completed", None


def _append_capped(buf: bytearray, chunk: bytes) -> bool:
    buf.extend(chunk)
    if len(buf) > MAX_CAPTURED_BYTES:
        del buf[: len(buf) - MAX_CAPTURED_BYTES]
        return True
    return False


def execute_engine(
    entrypoint: Path | list[str] | None,
    prompt: str,
    cwd: str,
    env: dict[str, str],
    timeout_secs: int | None,
    log_path: Path | None = None,
    on_activity: Callable[[str], None] | None = None,
    on_child_start: Callable[[int], None] | None = None,
) -> tuple[int, dict[str, Any], str]:
    """Run a headless engine plugin, native command, or non-interactive `shell`, streaming progress live."""
    is_shell = entrypoint is None
    if is_shell:
        shell_bin = "/bin/bash" if Path("/bin/bash").is_file() else "sh"
        cmd = [shell_bin, "-c", prompt]
    elif isinstance(entrypoint, (list, tuple)):
        cmd = [str(part) for part in entrypoint]
    else:
        cmd = [str(entrypoint)]
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL if is_shell else subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        bufsize=0,
        start_new_session=True,
    )
    if on_child_start is not None:
        try:
            on_child_start(proc.pid)
        except Exception:
            pass

    killed_by_signal = False

    def _kill_proc_tree(sig: int) -> None:
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            pass
        except PermissionError:
            try:
                proc.send_signal(sig)
            except ProcessLookupError:
                pass

    def _on_term(_signum: int, _frame: Any) -> None:
        nonlocal killed_by_signal
        killed_by_signal = True
        _kill_proc_tree(signal.SIGTERM)

    prev_sigterm = signal.signal(signal.SIGTERM, _on_term)
    prev_sighup = signal.signal(signal.SIGHUP, _on_term)

    stdout_buf, stderr_buf = bytearray(), bytearray()
    stdout_truncated = [False]
    log_lock = threading.Lock()
    log_file = None
    if log_path is not None:
        ensure_private_dir(log_path.parent)
        log_file = os.fdopen(os.open(str(log_path), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), "ab")

    def _record_live(chunk: bytes) -> None:
        if log_file is not None:
            with log_lock:
                log_file.write(chunk)
                log_file.flush()
        if on_activity is not None:
            for line in strip_ansi(chunk.decode("utf-8", errors="replace")).splitlines():
                if line.strip():
                    on_activity(line.strip())

    def _pump(fd: int, buf: bytearray, stream_live: bool, trunc_flag: list[bool] | None = None) -> None:
        while True:
            try:
                chunk = os.read(fd, 4096)
            except OSError:
                break
            if not chunk:
                break
            if _append_capped(buf, chunk) and trunc_flag is not None:
                trunc_flag[0] = True
            if stream_live:
                _record_live(chunk)

    out_fd = proc.stdout.fileno() if proc.stdout is not None else None
    err_fd = proc.stderr.fileno() if proc.stderr is not None else None
    t_out = threading.Thread(target=_pump, args=(out_fd, stdout_buf, is_shell, stdout_truncated), daemon=True) if out_fd is not None else None
    t_err = threading.Thread(target=_pump, args=(err_fd, stderr_buf, True, None), daemon=True) if err_fd is not None else None
    if t_out is not None:
        t_out.start()
    if t_err is not None:
        t_err.start()

    try:
        if proc.stdin is not None:
            try:
                proc.stdin.write(prompt.encode("utf-8"))
                proc.stdin.flush()
            except BrokenPipeError:
                pass
            finally:
                proc.stdin.close()
        try:
            rc = proc.wait(timeout=timeout_secs if (timeout_secs and timeout_secs > 0) else None)
        except subprocess.TimeoutExpired:
            _kill_proc_tree(signal.SIGKILL)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
            rc = 124
            _append_capped(stderr_buf, f"\nworker timed out after {timeout_secs}s\n".encode("utf-8"))
    finally:
        if t_out is not None:
            t_out.join(timeout=2.0)
        if t_err is not None:
            t_err.join(timeout=2.0)
        # `bufsize=0` makes stdout/stderr unbuffered `FileIO`, so `.close()` never deadlocks on a
        # BufferedReader lock even if a lingering background grandchild still holds the write end.
        for fh in (proc.stdout, proc.stderr, log_file):
            if fh is not None:
                fh.close()
        signal.signal(signal.SIGTERM, prev_sigterm)
        signal.signal(signal.SIGHUP, prev_sighup)

    if killed_by_signal and rc == 0:
        rc = 143
    stdout_text = stdout_buf.decode("utf-8", errors="replace")
    stderr_text = stderr_buf.decode("utf-8", errors="replace").strip()
    parsed = (
        {"response": strip_ansi(stdout_text).strip(), "session_id": None, "served_model": "sh"}
        if is_shell
        else parse_engine_stdout(stdout_text, env.get("COOK_SESSION_ID"), truncated=stdout_truncated[0])
    )
    return rc, parsed, stderr_text


def _write_all(fd: int, data: bytes) -> None:
    """Write all bytes to a PTY master fd, looping cleanly past partial writes."""
    view = memoryview(data)
    while view:
        try:
            written = os.write(fd, view)
        except BlockingIOError:
            time.sleep(0.005)
            continue
        if written <= 0:
            break
        view = view[written:]


def execute_pty(
    command: str,
    cwd: str,
    env: dict[str, str],
    wdir: Path,
    meta_path: Path,
    log_path: Path,
    timeout_secs: int | None,
    idle_alert_secs: int | None,
    notify_addr: str | None,
    root: Path,
    name: str,
    on_activity: Callable[[str], None],
    on_child_start: Callable[[int], None] | None = None,
    update_meta: Callable[[Callable[[dict[str, Any]], None]], None] | None = None,
) -> tuple[int, dict[str, Any], str]:
    """Run an interactive command inside a controlling PTY with atomic stdin queue & idle detection."""
    in_dir = wdir / "in"
    ensure_private_dir(in_dir)
    pty_env = {**env, "TERM": env.get("TERM") or "xterm-256color"}

    master_fd, slave_fd = pty.openpty()
    try:
        fcntl.ioctl(slave_fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    except OSError:
        pass

    def _setup_ctty() -> None:
        os.setsid()
        try:
            fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)
        except OSError:
            pass

    proc = subprocess.Popen(
        ["sh", "-c", command],
        cwd=cwd,
        env=pty_env,
        stdin=slave_fd,
        stdout=slave_fd,
        stderr=slave_fd,
        preexec_fn=_setup_ctty,
        close_fds=True,
    )
    os.close(slave_fd)
    if on_child_start is not None:
        try:
            on_child_start(proc.pid)
        except Exception:
            pass

    killed_by_signal = False

    def _on_term(_signum: int, _frame: Any) -> None:
        nonlocal killed_by_signal
        killed_by_signal = True
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass

    prev_sigterm = signal.signal(signal.SIGTERM, _on_term)
    prev_sighup = signal.signal(signal.SIGHUP, _on_term)

    out_buf = bytearray()
    log_file = os.fdopen(os.open(str(log_path), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), "ab")
    t_start = last_io_mono = time.monotonic()
    idle_alerted = timed_out = False

    def _tail_clean(max_bytes: int = 8192) -> str:
        tail_bytes = bytes(out_buf[-max_bytes:]) if len(out_buf) > max_bytes else bytes(out_buf)
        return strip_ansi(tail_bytes.decode("utf-8", errors="replace"))

    def _set_blocked(is_blocked: bool) -> None:
        def _mut(cur: dict[str, Any]) -> None:
            if cur.get("status") not in ("running", "blocked"):
                return
            cur["status"] = "blocked" if is_blocked else "running"
            cur["blocked_reason"] = "idle_pty" if is_blocked else None
            if is_blocked:
                non_empty = [l.strip() for l in _tail_clean().splitlines() if l.strip()]
                if non_empty:
                    cur["last_activity"] = non_empty[-1][:220]
            else:
                # Clear per-transition blocked alert marker when worker resumes active I/O
                # so a future running -> blocked transition can alert again.
                cur["blocked_notified_ms"] = None
                cur.pop("blocked_notified_by", None)

        try:
            if update_meta is not None:
                update_meta(_mut)
            else:
                cur = json.loads(meta_path.read_text(encoding="utf-8"))
                _mut(cur)
                atomic_write_json(meta_path, cur)
        except Exception:
            pass

    sel = selectors.DefaultSelector()
    sel.register(master_fd, selectors.EVENT_READ, "pty")
    in_watcher = DirWatcher([in_dir])
    watch_fd = getattr(in_watcher, "_inotify_fd", None)
    if watch_fd is not None:
        try:
            sel.register(watch_fd, selectors.EVENT_READ, "in")
        except Exception:
            watch_fd = None

    try:
        while True:
            for inp in sorted(p for p in in_dir.iterdir() if p.suffix == ".json" and not p.name.startswith(".")):
                try:
                    data = str(json.loads(inp.read_text(encoding="utf-8")).get("data") or "").encode("utf-8")
                    if data:
                        _write_all(master_fd, data)
                        last_io_mono = time.monotonic()
                        if idle_alerted:
                            idle_alerted = False
                            _set_blocked(False)
                except OSError:
                    pass
                finally:
                    inp.unlink(missing_ok=True)

            wait_s = 0.2 if watch_fd is not None else 0.05
            events = sel.select(timeout=wait_s)
            pty_ready = False
            for key, _ in events:
                if key.data == "in" and watch_fd is not None:
                    in_watcher._drain_fd(watch_fd)
                elif key.data == "pty":
                    pty_ready = True

            if pty_ready:
                try:
                    chunk = os.read(master_fd, 4096)
                except OSError as exc:
                    if exc.errno == errno.EIO:
                        chunk = b""
                    else:
                        raise
                if not chunk:
                    break
                _append_capped(out_buf, chunk)
                log_file.write(chunk)
                log_file.flush()
                last_io_mono = time.monotonic()
                if idle_alerted:
                    idle_alerted = False
                    _set_blocked(False)
                for line in strip_ansi(chunk.decode("utf-8", errors="replace")).splitlines():
                    if line.strip():
                        on_activity(line.strip())

            if proc.poll() is not None and not pty_ready:
                drain_sel = selectors.DefaultSelector()
                drain_sel.register(master_fd, selectors.EVENT_READ)
                try:
                    while drain_sel.select(timeout=0.02):
                        try:
                            chunk = os.read(master_fd, 4096)
                        except OSError:
                            break
                        if not chunk:
                            break
                        _append_capped(out_buf, chunk)
                        log_file.write(chunk)
                        log_file.flush()
                finally:
                    drain_sel.close()
                break

            now_mono = time.monotonic()
            if timeout_secs and timeout_secs > 0 and (now_mono - t_start) >= timeout_secs:
                timed_out = True
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                break

            if idle_alert_secs and idle_alert_secs > 0 and not idle_alerted and (now_mono - last_io_mono) >= idle_alert_secs:
                idle_alerted = True
                _set_blocked(True)
                if notify_addr and claim_worker_blocked_notice(wdir, "pty"):
                    tail = "\n".join(_tail_clean().splitlines()[-25:]).strip()
                    try:
                        push_signal(
                            root,
                            notify_addr,
                            f"wblk-{name}-{now_ms()}",
                            f"worker:{name}",
                            (
                                f"Worker `{name}` (pty) has been idle for {idle_alert_secs}s and may be blocked waiting for input.\n"
                                f"Send input: `cook ctl workers send {name} \"<text>\"` (or `--key ctrl-c`)\n"
                                f"Read more: `cook ctl workers peek {name}`\n\n"
                                f"```\n{(tail or '(no output yet)')[-1200:]}\n```"
                            ),
                        )
                    except Exception:
                        release_worker_blocked_notice(wdir, "pty")
    finally:
        sel.close()
        in_watcher.close()
        try:
            os.close(master_fd)
        except OSError:
            pass
        log_file.close()
        signal.signal(signal.SIGTERM, prev_sigterm)
        signal.signal(signal.SIGHUP, prev_sighup)

    rc = 124 if timed_out else proc.wait(timeout=5)
    if not timed_out and killed_by_signal and rc == 0:
        rc = 143
    clean_text = strip_ansi(out_buf.decode("utf-8", errors="replace")).strip()
    err = f"pty timed out after {timeout_secs}s" if timed_out else (clean_text[-500:] if rc != 0 else "")
    return rc, {"response": clean_text, "session_id": None, "served_model": "pty"}, err
