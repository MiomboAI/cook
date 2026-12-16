//! Real-process integration tests for Layer 0 promotion, graceful reload, and automatic rollback.

use cook::boot::promote_binary;
use cook::ctl::trigger_reload;
use cook::store::{create_private_dirs, now_ms, Address, Layout, ThreadStore};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn agent_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cook"))
}

fn temp_layout(tag: &str) -> Layout {
    let dir = std::env::temp_dir().join(format!(
        "agent-v3-boot-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    create_private_dirs(&dir).expect("temp dir");
    Layout::new(dir)
}

fn wait_for_pid(layout: &Layout, avoid_pid: Option<u64>, timeout: Duration) -> u64 {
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
        thread::sleep(Duration::from_millis(30));
    }
    panic!("timed out waiting for READY pid (avoid={avoid_pid:?})");
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn layer0_promotes_and_rolls_back_crashing_binary_with_stderr_report() {
    let layout = temp_layout("crash-rollback");
    let bin = agent_bin();
    let child = Command::new(&bin)
        .args(["boot", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_BOOT_READY_TIMEOUT_SECS", "2")
        .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn boot");
    let _guard = ChildGuard(child);

    let pid1 = wait_for_pid(&layout, None, Duration::from_secs(5));
    let notify = Address::system("boot");

    // 1. Valid promote + continuation note.
    promote_binary(&layout, &bin, notify.clone(), Some("clean upgrade ok")).expect("promote");
    trigger_reload(&layout).expect("reload");
    let pid2 = wait_for_pid(&layout, Some(pid1), Duration::from_secs(5));
    assert_ne!(pid1, pid2);

    let reply_path = ThreadStore::new(layout.threads_dir()).last_reply_path(&notify);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_note = false;
    while Instant::now() < deadline {
        if fs::read_to_string(&reply_path)
            .map(|s| s.contains("clean upgrade ok"))
            .unwrap_or(false)
        {
            saw_note = true;
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(saw_note, "expected new kernel to process continuation note");

    // 2. Promote broken binary -> automatic rollback + stderr report.
    let broken = layout.root().join("broken.sh");
    fs::write(
        &broken,
        "#!/bin/sh\necho 'simulated boot panic!' >&2\nexit 1\n",
    )
    .expect("write");
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o700)).expect("chmod");
    let good_before = fs::read_link(layout.current_bin()).expect("good link");

    promote_binary(&layout, &broken, notify.clone(), None).expect("promote broken");
    let _ = fs::remove_file(&reply_path);
    trigger_reload(&layout).expect("reload 2");

    let pid3 = wait_for_pid(&layout, Some(pid2), Duration::from_secs(6));
    assert_ne!(pid2, pid3);
    assert_eq!(
        fs::read_link(layout.current_bin()).expect("restored"),
        good_before
    );

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_err = false;
    while Instant::now() < deadline {
        if fs::read_to_string(&reply_path)
            .map(|s| s.contains("simulated boot panic!"))
            .unwrap_or(false)
        {
            saw_err = true;
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        saw_err,
        "expected restored kernel to receive rollback stderr"
    );

    drop(_guard);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn layer0_rolls_back_hung_binary_and_ctl_promote_guards_selftest() {
    let layout = temp_layout("hung-selftest");
    let bin = agent_bin();

    // Candidate failing selftest must be rejected by `cook ctl promote`.
    let bad = layout.root().join("bad-self.sh");
    fs::write(&bad, "#!/bin/sh\necho 'bad selftest' >&2\nexit 2\n").expect("write");
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o700)).expect("chmod");
    let out = Command::new(&bin)
        .args(["ctl", "promote"])
        .arg(&bad)
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("promote");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("candidate selftest failed"));

    let child = Command::new(&bin)
        .args(["boot", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_BOOT_READY_TIMEOUT_SECS", "1")
        .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    let _guard = ChildGuard(child);
    let pid1 = wait_for_pid(&layout, None, Duration::from_secs(5));

    let hung = layout.root().join("hung.sh");
    fs::write(
        &hung,
        "#!/bin/sh\necho 'hanging boot forever' >&2\nsleep 30\n",
    )
    .expect("write");
    fs::set_permissions(&hung, fs::Permissions::from_mode(0o700)).expect("chmod");
    let good = fs::read_link(layout.current_bin()).expect("good");
    let notify = Address::system("boot");
    promote_binary(&layout, &hung, notify.clone(), None).expect("promote hung");
    trigger_reload(&layout).expect("reload");

    let pid2 = wait_for_pid(&layout, Some(pid1), Duration::from_secs(6));
    assert_ne!(pid1, pid2);
    assert_eq!(fs::read_link(layout.current_bin()).expect("restored"), good);

    let reply_path = ThreadStore::new(layout.threads_dir()).last_reply_path(&notify);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_hang = false;
    while Instant::now() < deadline {
        if fs::read_to_string(&reply_path)
            .map(|s| s.contains("hanging boot forever"))
            .unwrap_or(false)
        {
            saw_hang = true;
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(saw_hang, "expected rollback report after READY timeout");

    drop(_guard);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn ctl_check_and_promote_catch_broken_python_plugin_and_invalid_mcp_json() {
    let layout = temp_layout("ctl-check");
    let bin = agent_bin();
    // 0. Unconfigured empty instance fails full `ctl check` (matching boot) and passes `--structural`.
    let empty_check = Command::new(&bin)
        .args(["ctl", "check", "--skip-plugins"])
        .env("COOK_ROOT", layout.root())
        .env_remove("COOK_ENGINE")
        .env_remove("COOK_COMMAND")
        .output()
        .expect("empty ctl check");
    assert!(
        !empty_check.status.success(),
        "empty instance without COOK_ENGINE must fail non-structural ctl check"
    );
    let structural_check = Command::new(&bin)
        .args(["ctl", "check", "--skip-plugins", "--structural"])
        .env("COOK_ROOT", layout.root())
        .env_remove("COOK_ENGINE")
        .env_remove("COOK_COMMAND")
        .output()
        .expect("structural ctl check");
    assert!(
        structural_check.status.success(),
        "structural ctl check should allow provisioning before COOK_ENGINE is set"
    );

    // Command-only without COOK_ENGINE and COOK_ENGINE=mock must both fail preflight (matching kernel boot).
    for bad_env in ["COOK_COMMAND=true\n", "COOK_ENGINE=mock\n"] {
        fs::write(layout.env_path(), bad_env).expect("write bad .env");
        let bad_chk = Command::new(&bin)
            .args(["ctl", "check", "--skip-plugins"])
            .env("COOK_ROOT", layout.root())
            .env_remove("COOK_ENGINE")
            .env_remove("COOK_COMMAND")
            .output()
            .expect("bad ctl check");
        assert!(
            !bad_chk.status.success(),
            "expected ctl check to reject {bad_env:?} matching kernel boot"
        );
    }

    fs::write(
        layout.env_path(),
        "COOK_ENGINE=command\nCOOK_COMMAND=true\n",
    )
    .expect("write command .env");

    // 1. Healthy workspace passes `cook ctl check`.
    let ok_out = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl check");
    assert!(
        ok_out.status.success(),
        "expected healthy check to pass: stdout={} stderr={}",
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let ok_json: serde_json::Value =
        serde_json::from_slice(&ok_out.stdout).expect("valid check json");
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["selftest_ok"], true);
    assert!(
        ok_json["plugins_checked"].as_u64().unwrap_or(0) >= 10,
        "expected bundled python plugins checked, got {ok_json}"
    );

    // 2. Syntax-broken instance-local Python plugin + plugin-declared JSON config must fail BOTH `check` and `promote`!
    let bad_plugin_dir = layout.root().join("plugins").join("badtool");
    create_private_dirs(&bad_plugin_dir).expect("mkdir badtool");
    fs::write(
        bad_plugin_dir.join("plugin.json"),
        r#"{"name": "badtool", "kind": "tool", "config_files": ["badtool.json"]}"#,
    )
    .expect("manifest");
    let bad_ctl = bad_plugin_dir.join("ctl");
    fs::write(&bad_ctl, "#!/usr/bin/env python3\ndef oops(:\n    pass\n").expect("bad ctl");
    fs::set_permissions(&bad_ctl, fs::Permissions::from_mode(0o700)).expect("chmod");
    fs::write(layout.root().join("mcp.json"), "{ invalid json").expect("bad mcp.json");
    fs::write(layout.root().join("badtool.json"), "{ broken custom").expect("bad badtool.json");

    let fail_check = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("failing ctl check");
    assert!(!fail_check.status.success());
    let fail_stderr = String::from_utf8_lossy(&fail_check.stderr);
    assert!(
        fail_stderr.contains("badtool/ctl") && fail_stderr.contains("SyntaxError"),
        "expected badtool SyntaxError, got: {fail_stderr}"
    );
    assert!(
        fail_stderr.contains("mcp.json") && fail_stderr.contains("badtool.json"),
        "expected mcp.json and plugin-declared badtool.json errors, got: {fail_stderr}"
    );

    let fail_promote = Command::new(&bin)
        .args(["ctl", "promote"])
        .arg(&bin)
        .args(["--no-reload"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("blocked promote");
    assert!(!fail_promote.status.success());
    let prom_stderr = String::from_utf8_lossy(&fail_promote.stderr);
    assert!(
        prom_stderr.contains("pre-promote check failed") && prom_stderr.contains("badtool/ctl"),
        "expected promote blocked on broken plugin, got: {prom_stderr}"
    );
    assert!(
        !layout.current_bin().exists(),
        "promote must not swap bin/current when pre-promote check fails"
    );

    // 3. Fix all -> `cook ctl check` passes AND `cook ctl status` lists plugin-declared `badtool.json`!
    fs::write(&bad_ctl, "#!/usr/bin/env python3\nprint('ok')\n").expect("fix ctl");
    fs::write(layout.root().join("mcp.json"), r#"{"mcpServers": {}}"#).expect("fix mcp.json");
    fs::write(layout.root().join("badtool.json"), r#"{"enabled": true}"#)
        .expect("fix badtool.json");
    let fixed_check = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("fixed ctl check");
    assert!(
        fixed_check.status.success(),
        "expected fixed check to pass: stderr={}",
        String::from_utf8_lossy(&fixed_check.stderr)
    );
    let status_out = Command::new(&bin)
        .args(["ctl", "status"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl status");
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_out.stdout).expect("status json");
    assert!(
        status_json["workspace"]["files"]
            .as_array()
            .is_some_and(|a| a.iter().any(|f| f == "badtool.json")),
        "expected plugin-declared badtool.json in status workspace.files, got {status_json}"
    );

    // 4. Non-executable declared entrypoint must fail `ctl check` and give a chmod hint on `ctl <tool>`,
    //    and omitting a tool plugin prefix must suggest the owning plugin from plugin.json `commands`!
    fs::write(
        bad_plugin_dir.join("plugin.json"),
        r#"{"name": "badtool", "kind": "tool", "entrypoints": {"ctl": "ctl"}, "commands": ["frobnicate"], "config_files": ["badtool.json"]}"#,
    )
    .expect("manifest with entrypoints+commands");
    fs::set_permissions(&bad_ctl, fs::Permissions::from_mode(0o644)).expect("non-exec");

    let non_exec_check = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("non-exec ctl check");
    assert!(!non_exec_check.status.success());
    assert!(
        String::from_utf8_lossy(&non_exec_check.stderr).contains("not executable"),
        "expected non-executable error from ctl check, got: {}",
        String::from_utf8_lossy(&non_exec_check.stderr)
    );

    let non_exec_call = Command::new(&bin)
        .args(["ctl", "badtool", "frobnicate"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("non-exec call");
    assert!(!non_exec_call.status.success());
    assert!(
        String::from_utf8_lossy(&non_exec_call.stderr).contains("chmod +x"),
        "expected chmod +x hint, got: {}",
        String::from_utf8_lossy(&non_exec_call.stderr)
    );

    let hint_out = Command::new(&bin)
        .args(["ctl", "frobnicate"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("subcmd hint");
    assert!(!hint_out.status.success());
    let hint_err = String::from_utf8_lossy(&hint_out.stderr);
    assert!(
        hint_err.contains("cook ctl badtool frobnicate") && hint_err.contains("Tool plugins"),
        "expected plugin-agnostic subcommand hint + tool listing, got: {hint_err}"
    );

    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn layer0_supervises_daemons_restarts_on_ctl_and_reconciles_daemons_json() {
    let layout = temp_layout("daemons");
    let bin = agent_bin();
    let ddir = layout.root().join("plugins").join("echod");
    create_private_dirs(&ddir).expect("mkdir echod");
    fs::write(
        ddir.join("plugin.json"),
        r#"{"name":"echod","kind":"tool","entrypoints":{"listen":"listen"}}"#,
    )
    .expect("manifest");
    let listen = ddir.join("listen");
    fs::write(
        &listen,
        "#!/usr/bin/env python3\nimport os, signal, sys, time\nfrom pathlib import Path\n\
         root = Path(os.environ['COOK_ROOT'])\n\
         (root / 'run' / 'echod.pid').write_text(str(os.getpid()))\n\
         print('echod started', os.getpid(), flush=True)\n\
         stop = False\n\
         def _h(*_a):\n    global stop\n    stop = True\n\
         signal.signal(signal.SIGTERM, _h)\n\
         while not stop:\n    time.sleep(0.05)\n",
    )
    .expect("listen");
    fs::set_permissions(&listen, fs::Permissions::from_mode(0o755)).expect("chmod");
    fs::write(layout.daemons_config_path(), r#"{"daemons": ["echod"]}"#).expect("daemons.json");

    let boot_child = Command::new(&bin)
        .args(["boot", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_BOOT_READY_TIMEOUT_SECS", "5")
        .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn cook boot");
    let _guard = ChildGuard(boot_child);
    let _ = wait_for_pid(&layout, None, Duration::from_secs(5));

    // Wait for `echod` daemon to come up under Layer 0 supervision.
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut first_pid = None;
    while Instant::now() < deadline {
        let out = Command::new(&bin)
            .args(["ctl", "daemons"])
            .env("COOK_ROOT", layout.root())
            .output()
            .expect("ctl daemons");
        if out.status.success() {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                if let Some(d) = v["daemons"].as_array().and_then(|a| a.first()) {
                    if d["name"] == "echod" && d["status"] == "running" {
                        first_pid = d["pid"].as_u64();
                        if first_pid.is_some() {
                            break;
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    let pid1 = first_pid.expect("expected echod daemon running under Layer 0");
    assert!(layout.logs_dir().join("echod.log").is_file());

    // Hot-restart `echod` via `cook ctl restart echod` -> PID changes and restarts >= 1!
    let restart_out = Command::new(&bin)
        .args(["ctl", "restart", "echod"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl restart");
    assert!(restart_out.status.success());

    let deadline2 = Instant::now() + Duration::from_secs(6);
    let mut restarted = false;
    while Instant::now() < deadline2 {
        let out = Command::new(&bin)
            .args(["ctl", "daemons"])
            .env("COOK_ROOT", layout.root())
            .output()
            .expect("ctl daemons after restart");
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            if let Some(d) = v["daemons"].as_array().and_then(|a| a.first()) {
                if d["status"] == "running"
                    && d["pid"].as_u64().is_some_and(|p| p != pid1)
                    && d["restarts"].as_u64().unwrap_or(0) >= 1
                {
                    restarted = true;
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(restarted, "expected echod hot-restart to spawn new PID");

    // Hot-reconcile `daemons.json` removal -> Layer 0 stops echod cleanly without rebooting!
    thread::sleep(Duration::from_millis(20));
    fs::write(layout.daemons_config_path(), r#"{"daemons": []}"#).expect("empty daemons.json");
    let deadline3 = Instant::now() + Duration::from_secs(6);
    let mut emptied = false;
    while Instant::now() < deadline3 {
        let out = Command::new(&bin)
            .args(["ctl", "daemons"])
            .env("COOK_ROOT", layout.root())
            .output()
            .expect("ctl daemons empty");
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            if v["count"].as_u64() == Some(0) {
                emptied = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(emptied, "expected daemons.json edit to stop removed daemon");

    drop(_guard);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn layer0_reloads_dotenv_edits_and_deletions_live_on_daemon_restart() {
    let layout = temp_layout("dotenv-reload");
    layout.ensure_dirs().expect("dirs");
    let bin = agent_bin();
    let probe_out = layout.root().join("probe.txt");
    let daemon_dir = layout.root().join("plugins").join("envprobe");
    create_private_dirs(&daemon_dir).expect("plugin dir");
    fs::write(
        daemon_dir.join("plugin.json"),
        r#"{"name":"envprobe","kind":"tool","entrypoints":{"listen":"listen"}}"#,
    )
    .expect("manifest");
    fs::write(
        daemon_dir.join("listen"),
        format!(
            "#!/bin/sh\nprintf 'A=%s;B=%s\\n' \"${{LIVE_A:-<unset>}}\" \"${{LIVE_B:-<unset>}}\" > \"{}\"\ntrap 'exit 0' TERM INT\nwhile true; do sleep 1; done\n",
            probe_out.display()
        ),
    )
    .expect("listen");
    fs::set_permissions(daemon_dir.join("listen"), fs::Permissions::from_mode(0o700))
        .expect("chmod");
    fs::write(layout.daemons_config_path(), r#"{"daemons":["envprobe"]}"#).expect("daemons.json");
    fs::write(layout.env_path(), "LIVE_A=v1\nLIVE_B=keep1\n").expect("initial .env");

    // Pre-populate LIVE_A & LIVE_B on boot's own env (simulating systemd `EnvironmentFile=`).
    let child = Command::new(&bin)
        .args(["boot", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env("LIVE_A", "v1")
        .env("LIVE_B", "keep1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn boot");
    let _guard = ChildGuard(child);
    let _ = wait_for_pid(&layout, None, Duration::from_secs(5));

    let wait_probe = |want: &str| {
        let dl = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl {
            if fs::read_to_string(&probe_out)
                .map(|s| s.trim() == want)
                .unwrap_or(false)
            {
                return;
            }
            thread::sleep(Duration::from_millis(40));
        }
        panic!(
            "expected probe {want:?}, got {:?}",
            fs::read_to_string(&probe_out)
        );
    };
    wait_probe("A=v1;B=keep1");

    // Edit LIVE_A and delete LIVE_B in `.env`, then restart only `envprobe`.
    fs::write(layout.env_path(), "LIVE_A=v2\n").expect("updated .env");
    let restart = Command::new(&bin)
        .args(["ctl", "restart", "envprobe"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl restart");
    assert!(restart.status.success());
    wait_probe("A=v2;B=<unset>");

    drop(_guard);
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn ctl_check_catches_missing_configured_engine_binary_and_standalone_kernel_reloads_in_place() {
    let layout = temp_layout("engine-bin-and-reload");
    let bin = agent_bin();
    let eng_dir = layout.root().join("plugins").join("engines").join("mycli");
    create_private_dirs(&eng_dir).expect("mkdir engine plugin");
    fs::write(
        eng_dir.join("plugin.json"),
        r#"{"name":"mycli","kind":"engine","binary":"mycli","runtime":"python3"}"#,
    )
    .expect("manifest");
    let run_script = eng_dir.join("run");
    fs::write(&run_script, "#!/usr/bin/env python3\nprint('ok')\n").expect("run");
    fs::set_permissions(&run_script, fs::Permissions::from_mode(0o755)).expect("chmod");

    // 1. Stale MYCLI_BIN in `.env` -> `cook ctl check` must catch it proactively!
    fs::write(
        layout.env_path(),
        "COOK_ENGINE=mycli\nMYCLI_BIN=/nonexistent/path/to/mycli\n",
    )
    .expect("write bad .env");
    let bad = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .env_remove("COOK_ENGINE")
        .env_remove("MYCLI_BIN")
        .output()
        .expect("bad ctl check");
    assert!(!bad.status.success());
    let bad_err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad_err.contains("/nonexistent/path/to/mycli") && bad_err.contains("not found"),
        "expected stale binary error, got: {bad_err}"
    );

    // 2. Point MYCLI_BIN to a real executable -> `cook ctl check` passes!
    let fake_cli = layout.root().join("fake-mycli");
    fs::write(&fake_cli, "#!/bin/sh\necho ok\n").expect("fake cli");
    fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o755)).expect("chmod fake");
    fs::write(
        layout.env_path(),
        format!("COOK_ENGINE=mycli\nMYCLI_BIN={}\n", fake_cli.display()),
    )
    .expect("write good .env");
    let good = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .env_remove("COOK_ENGINE")
        .env_remove("MYCLI_BIN")
        .output()
        .expect("good ctl check");
    assert!(
        good.status.success(),
        "expected healthy ctl check, stderr={}",
        String::from_utf8_lossy(&good.stderr)
    );

    // 2b. Even when invoked inside a live kernel whose inherited process env still holds the
    //     stale pre-reload `MYCLI_BIN`, `cook ctl check` MUST honor the repaired on-disk `.env`!
    let good_under_stale_env = Command::new(&bin)
        .args(["ctl", "check"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_ENGINE", "mycli")
        .env("MYCLI_BIN", "/nonexistent/stale/pre-reload-env")
        .output()
        .expect("ctl check under stale inherited env");
    assert!(
        good_under_stale_env.status.success(),
        "ctl check must validate repaired on-disk .env over stale inherited process env, stderr={}",
        String::from_utf8_lossy(&good_under_stale_env.stderr)
    );

    // 3. Standalone `cook kernel --mock` survives `cook ctl reload` via in-place re-exec!
    let mut k_child = Command::new(&bin)
        .args(["kernel", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env_remove("COOK_ENV_FRESH")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn standalone kernel");
    let orig_pid = k_child.id();
    let _ = wait_for_pid(&layout, None, Duration::from_secs(5));
    let before_ready = fs::read_to_string(layout.ready_path()).expect("ready before");

    // Mutate `.env` before reloading to verify standalone re-exec picks up `.env` edits live.
    fs::write(
        layout.env_path(),
        format!(
            "COOK_NAME=reloaded-agent\nCOOK_ENGINE=mycli\nMYCLI_BIN={}\n",
            fake_cli.display()
        ),
    )
    .expect("update .env");

    let reload = Command::new(&bin)
        .args(["ctl", "reload"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl reload");
    assert!(reload.status.success());

    // Wait for `run/ready` to be rewritten with a newer `started_ms` and the updated `COOK_NAME`!
    let dl = Instant::now() + Duration::from_secs(6);
    let mut reloaded = false;
    while Instant::now() < dl {
        if let Ok(after_ready) = fs::read_to_string(layout.ready_path()) {
            if after_ready != before_ready && after_ready.contains("reloaded-agent") {
                reloaded = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        reloaded,
        "expected standalone kernel to re-exec and pick up .env edits live"
    );
    assert_eq!(
        k_child.try_wait().expect("try_wait"),
        None,
        "standalone kernel must still be alive"
    );
    assert_eq!(k_child.id(), orig_pid);

    let _ = k_child.kill();
    let _ = k_child.wait();
    let _ = fs::remove_dir_all(layout.root());
}

#[test]
fn astra_r5_k3_false_keyed_event_and_invalid_receipt_marker_never_retire_promotion() {
    use cook::store::{fnv1a_hex, write_json_atomic, Address, Event, PromoteMeta};

    let bin = agent_bin();

    // Subcase A: Precreated `state/inbox/key-<occurrence>.json` with matching id+addr but
    // WRONG_CONTENT must refuse to retire `pending_verify`; repairing it delivers real note!
    {
        let layout = temp_layout("r5-k3-wrong-key");
        layout.ensure_dirs().expect("dirs");
        let rel = layout.releases_dir().join("cook-r5-k3a");
        fs::copy(&bin, &rel).expect("copy release");
        fs::set_permissions(&rel, fs::Permissions::from_mode(0o755)).expect("chmod");
        cook::store::replace_symlink_atomic(&layout.current_bin(), &rel).expect("link current");

        let occ_id = "prom-r5-k3a-occ".to_string();
        let meta = PromoteMeta {
            promoted_ms: cook::store::now_ms(),
            release_path: rel.display().to_string(),
            notify_addr: Address::try_new("cli:promo").expect("addr"),
            pending_verify: true,
            continuation_note: Some("MY_TEST_R5_REAL_NOTE".into()),
            occurrence_id: Some(occ_id.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        // Precreate forged keyed inbox event with matching id + addr but WRONG_CONTENT!
        let forged_path = layout.inbox_dir().join(format!("key-{occ_id}.json"));
        let forged = Event::signal(
            occ_id.clone(),
            Address::try_new("cli:promo").expect("addr"),
            "promote",
            "WRONG_CONTENT",
            cook::store::now_ms(),
        );
        write_json_atomic(&forged_path, &forged).expect("write forged");

        let child = Command::new(&bin)
            .args(["boot", "--mock"])
            .env("COOK_ROOT", layout.root())
            .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn boot");
        let _guard = ChildGuard(child);
        let _ = wait_for_pid(&layout, None, Duration::from_secs(5));
        // Wait strictly PAST min_uptime (1s) + verification check cycles so real verification runs!
        thread::sleep(Duration::from_millis(2_200));

        // 1) Forged `key-<occ>.json` MUST NOT have been consumed/executed by the child kernel
        //    and promotion MUST remain unretired with the intended continuation note intact.
        assert!(
            forged_path.is_file(),
            "child kernel must NOT consume or unlink conflicting key-<occ>.json while pending_verify=true"
        );
        let mem_log = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
        assert!(
            !mem_log.contains("WRONG_CONTENT"),
            "conflicting WRONG_CONTENT must never be admitted or executed: {mem_log}"
        );
        let meta_after: PromoteMeta = serde_json::from_str(
            &fs::read_to_string(layout.promote_meta_path()).expect("read meta"),
        )
        .expect("parse meta");
        assert!(
            meta_after.pending_verify,
            "forged keyed inbox payload must NOT retire pending_verify"
        );
        assert_eq!(
            meta_after.continuation_note.as_deref(),
            Some("MY_TEST_R5_REAL_NOTE")
        );

        // 2) Removing the forged file live allows boot to enqueue the genuine note, deliver
        //    MY_TEST_R5_REAL_NOTE once, and retire `pending_verify = false`!
        fs::remove_file(&forged_path).expect("remove forged key file");
        let dl = Instant::now() + Duration::from_secs(10);
        let mut delivered_real = false;
        while Instant::now() < dl {
            let meta_now = fs::read_to_string(layout.promote_meta_path())
                .ok()
                .and_then(|s| serde_json::from_str::<PromoteMeta>(&s).ok());
            let log_now = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
            if meta_now.is_some_and(|m| !m.pending_verify && m.continuation_note.is_none())
                && log_now.contains("MY_TEST_R5_REAL_NOTE")
            {
                delivered_real = true;
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
        assert!(
            delivered_real,
            "removing conflicting key file live must deliver MY_TEST_R5_REAL_NOTE and retire pending_verify"
        );
        let final_log = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
        assert!(
            !final_log.contains("WRONG_CONTENT"),
            "WRONG_CONTENT must never appear in execution history"
        );
        drop(_guard);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase B: Directory placed at `state/.promote-enqueued-<hash>.done` must NOT retire
    // `pending_verify`; removing the directory allows real continuation delivery and retirement!
    {
        let layout = temp_layout("r5-k3-dir-receipt");
        layout.ensure_dirs().expect("dirs");
        let rel = layout.releases_dir().join("cook-r5-k3b");
        fs::copy(&bin, &rel).expect("copy release");
        fs::set_permissions(&rel, fs::Permissions::from_mode(0o755)).expect("chmod");
        cook::store::replace_symlink_atomic(&layout.current_bin(), &rel).expect("link current");

        let occ_id = "prom-r5-k3b-occ".to_string();
        let meta = PromoteMeta {
            promoted_ms: cook::store::now_ms(),
            release_path: rel.display().to_string(),
            notify_addr: Address::try_new("cli:promo-b").expect("addr"),
            pending_verify: true,
            continuation_note: Some("MY_TEST_R5_DIR_RECOVERY".into()),
            occurrence_id: Some(occ_id.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        let receipt_dir = layout
            .promote_meta_path()
            .parent()
            .expect("state dir")
            .join(format!(".promote-enqueued-{}.done", fnv1a_hex(&occ_id)));
        fs::create_dir_all(&receipt_dir).expect("create fake receipt dir");

        let child = Command::new(&bin)
            .args(["boot", "--mock"])
            .env("COOK_ROOT", layout.root())
            .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn boot");
        let _guard = ChildGuard(child);
        let _ = wait_for_pid(&layout, None, Duration::from_secs(5));
        thread::sleep(Duration::from_millis(2_200));

        let meta_blocked: PromoteMeta = serde_json::from_str(
            &fs::read_to_string(layout.promote_meta_path()).expect("read meta"),
        )
        .expect("parse meta");
        assert!(
            meta_blocked.pending_verify,
            "directory at receipt marker path must NOT silently retire promotion"
        );
        assert_eq!(
            meta_blocked.continuation_note.as_deref(),
            Some("MY_TEST_R5_DIR_RECOVERY")
        );

        // Remove the bogus directory while boot is running -> live recovery delivers note & retires!
        fs::remove_dir_all(&receipt_dir).expect("repair receipt dir");
        let dl = Instant::now() + Duration::from_secs(8);
        let mut retired = false;
        while Instant::now() < dl {
            if let Ok(raw) = fs::read_to_string(layout.promote_meta_path()) {
                if let Ok(m) = serde_json::from_str::<PromoteMeta>(&raw) {
                    if !m.pending_verify && m.continuation_note.is_none() {
                        retired = true;
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(80));
        }
        assert!(
            retired,
            "expected promotion to recover and retire after receipt dir removed"
        );
        drop(_guard);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase C (R7-04): Stale valid-looking `.promote-enqueued-<hash>.done` marker paired with a
    // conflicting `key-<occ>.json` MUST NOT skip payload reconciliation or retire `pending_verify`!
    {
        let layout = temp_layout("k3-stale-marker");
        layout.ensure_dirs().expect("dirs");
        let rel = layout.releases_dir().join("cook-r7c");
        fs::copy(&bin, &rel).expect("copy bin");
        fs::set_permissions(&rel, fs::Permissions::from_mode(0o755)).expect("chmod");
        cook::store::replace_symlink_atomic(&layout.current_bin(), &rel).expect("link current");

        let occ_id = "prom-r7-stale-marker".to_string();
        let addr = Address::try_new("cli:promo-r7c").expect("addr");
        let meta = PromoteMeta {
            promoted_ms: cook::store::now_ms(),
            release_path: rel.display().to_string(),
            notify_addr: addr.clone(),
            pending_verify: true,
            continuation_note: Some("GENUINE_R7_NOTE".into()),
            occurrence_id: Some(occ_id.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        // Pre-seed BOTH a valid-looking receipt marker AND a conflicting keyed inbox entry!
        let receipt_path = layout
            .promote_meta_path()
            .parent()
            .expect("state dir")
            .join(format!(".promote-enqueued-{}.done", fnv1a_hex(&occ_id)));
        fs::write(&receipt_path, occ_id.as_bytes()).expect("write stale valid marker");
        let wrong_ev = Event::signal(occ_id.clone(), addr, "promote", "WRONG_STALE_CONTENT", 123);
        let key_path = cook::store::InboxSpool::new(layout.inbox_dir())
            .push_with_key(&occ_id, &wrong_ev)
            .expect("write conflicting key");

        let child = Command::new(&bin)
            .args(["boot", "--mock"])
            .env("COOK_ROOT", layout.root())
            .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn boot");
        let _guard = ChildGuard(child);
        let _ = wait_for_pid(&layout, None, Duration::from_secs(5));
        thread::sleep(Duration::from_millis(2_200));

        let meta_blocked: PromoteMeta = serde_json::from_str(
            &fs::read_to_string(layout.promote_meta_path()).expect("read meta"),
        )
        .expect("parse meta");
        assert!(
            meta_blocked.pending_verify,
            "stale marker with conflicting keyed file MUST NOT retire pending_verify"
        );
        let log_before = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
        assert!(
            !log_before.contains("WRONG_STALE_CONTENT"),
            "conflicting payload must never reach model even with stale marker: {log_before}"
        );

        // Removing conflicting key recovers live and delivers GENUINE_R7_NOTE!
        fs::remove_file(&key_path).expect("remove conflicting key");
        let dl = Instant::now() + Duration::from_secs(8);
        let mut recovered = false;
        while Instant::now() < dl {
            let m_ok = fs::read_to_string(layout.promote_meta_path())
                .ok()
                .and_then(|s| serde_json::from_str::<PromoteMeta>(&s).ok())
                .is_some_and(|m| !m.pending_verify && m.continuation_note.is_none());
            let log_now = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
            if m_ok && log_now.contains("GENUINE_R7_NOTE") {
                recovered = true;
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
        assert!(
            recovered,
            "removing conflicting key with stale marker present must deliver GENUINE_R7_NOTE and retire"
        );
        drop(_guard);
        let _ = fs::remove_dir_all(layout.root());
    }

    // Subcase D (R8-03): Competing alternate filename reusing promotion occurrence ID with
    // `WRONG_ALT_CONTENT` in `state/inbox/` MUST be quarantined while `cook boot` persists the
    // occurrence binding and delivers ONLY `GENUINE_R8_NOTE`!
    {
        let layout = temp_layout("k3-alt-filename");
        layout.ensure_dirs().expect("dirs");
        let rel = layout.releases_dir().join("cook-r8d");
        fs::copy(&bin, &rel).expect("copy bin");
        fs::set_permissions(&rel, fs::Permissions::from_mode(0o755)).expect("chmod");
        cook::store::replace_symlink_atomic(&layout.current_bin(), &rel).expect("link current");

        let occ_id = "prom-r8-alt-boot".to_string();
        let addr = Address::try_new("cli:promo-r8d").expect("addr");
        let meta = PromoteMeta {
            promoted_ms: cook::store::now_ms(),
            release_path: rel.display().to_string(),
            notify_addr: addr.clone(),
            pending_verify: true,
            continuation_note: Some("GENUINE_R8_NOTE".into()),
            occurrence_id: Some(occ_id.clone()),
        };
        write_json_atomic(&layout.promote_meta_path(), &meta).expect("write promote meta");

        // Pre-seed a competing alternate filename with the SAME occurrence ID & WRONG_ALT_CONTENT.
        let wrong_ev = Event::signal(occ_id.clone(), addr, "promote", "WRONG_ALT_CONTENT", 100);
        cook::store::InboxSpool::new(layout.inbox_dir())
            .push(&wrong_ev)
            .expect("push competing alt filename");

        let child = Command::new(&bin)
            .args(["boot", "--mock"])
            .env("COOK_ROOT", layout.root())
            .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn boot");
        let _guard = ChildGuard(child);
        let _ = wait_for_pid(&layout, None, Duration::from_secs(5));

        let dl = Instant::now() + Duration::from_secs(8);
        let mut delivered = false;
        while Instant::now() < dl {
            let m_ok = fs::read_to_string(layout.promote_meta_path())
                .ok()
                .and_then(|s| serde_json::from_str::<PromoteMeta>(&s).ok())
                .is_some_and(|m| !m.pending_verify && m.continuation_note.is_none());
            let log_now = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
            if m_ok && log_now.contains("GENUINE_R8_NOTE") {
                delivered = true;
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
        let log_final = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
        assert!(
            delivered,
            "boot must deliver GENUINE_R8_NOTE despite competing alternate filename: {log_final}"
        );
        assert!(
            !log_final.contains("WRONG_ALT_CONTENT"),
            "competing alternate filename payload MUST NOT execute: {log_final}"
        );
        assert!(
            layout.promote_binding_path(&occ_id).is_file(),
            "boot must persist durable promote-<hash>.expected.json binding"
        );
        drop(_guard);
        let _ = fs::remove_dir_all(layout.root());
    }
}

#[test]
fn astra_r12_01_graceful_reload_during_ledger_repair_gap_holds_admissions() {
    use cook::store::{
        event_payload_hash, fnv1a_hex, Address, Event, EventKind, InboxSpool, TrustTier,
    };

    let bin = agent_bin();
    let layout = temp_layout("r12-01-boot-reload-gap");
    layout.ensure_dirs().expect("dirs");
    let rel = layout.releases_dir().join("cook-r12");
    fs::copy(&bin, &rel).expect("copy bin");
    fs::set_permissions(&rel, fs::Permissions::from_mode(0o755)).expect("chmod");
    cook::store::replace_symlink_atomic(&layout.current_bin(), &rel).expect("link current");

    // Step 1: Boot cleanly, execute target event A once, verify ledger + durable sentinel created.
    let ts = cook::store::now_ms();
    let addr_a = Address::try_new("cli:r12a").expect("addr");
    let ev_a = Event {
        id: "ev-r12-boot-a".into(),
        addr: addr_a.clone(),
        kind: EventKind::Message,
        sender: "owner".into(),
        sender_id: None,
        trust: Some(TrustTier::Owner),
        from_bot: false,
        ambient: false,
        addressed_to_other: false,
        text: "R12_UNIQUE_A_EXEC".into(),
        ts_ms: ts,
    };
    let inbox = InboxSpool::new(layout.inbox_dir());
    {
        let mut child = Command::new(&bin)
            .args(["boot", "--mock"])
            .env("COOK_ROOT", layout.root())
            .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn boot 1");
        let _ = wait_for_pid(&layout, None, Duration::from_secs(5));
        assert!(
            !layout.consumed_ledger_path().exists()
                && !layout.consumed_ledger_marker_path().exists(),
            "clean first boot must start with neither ledger nor marker on disk"
        );
        inbox.push(&ev_a).expect("push A");
        let dl = Instant::now() + Duration::from_secs(5);
        while Instant::now() < dl
            && !fs::read_to_string(layout.event_log_path())
                .unwrap_or_default()
                .contains("R12_UNIQUE_A_EXEC")
        {
            thread::sleep(Duration::from_millis(30));
        }
        // Wait for A's receipt + ledger persistence.
        let dl2 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < dl2
            && (!layout.consumed_ledger_path().is_file()
                || !layout.consumed_ledger_marker_path().is_file())
        {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(layout.consumed_ledger_path().is_file());
        assert!(layout.consumed_ledger_marker_path().is_file());
        // Stop Step 1 cleanly with SIGTERM so `cook boot` shuts down its child kernel and removes `run/ready`.
        let _ = cook::store::signal_pid(child.id(), libc::SIGTERM);
        let _ = child.wait();
    }

    // Step 2: Simulate A's full receipt being pruned from the 256-file cache while a surviving
    // filler receipt remains on disk, then move `consumed.jsonl` aside and obstruct with an empty dir.
    let scope_a = fnv1a_hex("cli:r12a|msg|ev-r12-boot-a");
    let _ = fs::remove_file(layout.prepared_dir().join(format!("{scope_a}.json")));
    let filler_ev = Event::signal(
        "sig-r12-filler",
        Address::try_new("system:qa0").expect("addr"),
        "qa",
        "FILLER_SURV",
        ts + 5,
    );
    let scope_f = fnv1a_hex("system:qa0|sig|sig-r12-filler");
    let filler_receipt = serde_json::json!({
        "addr": "system:qa0",
        "event_id": "sig-r12-filler",
        "payload_hash": event_payload_hash(&filler_ev),
        "state": "published",
        "delivery_attempts": 1,
        "next_retry_ms": 0,
        "updated_ms": ts + 5,
        "outbox_file": null,
        "outbound": {
            "id": "out-r12-filler",
            "addr": "system:qa0",
            "text": "ok",
            "ts_ms": ts + 5,
            "reply_to_bot": false,
            "partial": false,
            "disposition": "suppressed"
        }
    });
    fs::write(
        layout.prepared_dir().join(format!("{scope_f}.json")),
        serde_json::to_string(&filler_receipt).expect("json"),
    )
    .expect("write filler receipt");
    let saved_ledger = layout.prepared_dir().join("consumed.saved");
    fs::rename(layout.consumed_ledger_path(), &saved_ledger).expect("save ledger");
    fs::create_dir(layout.consumed_ledger_path()).expect("obstruct ledger with dir");

    // Step 3: Start `cook boot --mock`, queue retry A + unrelated signal, then rmdir + `cook ctl reload`!
    let child = Command::new(&bin)
        .args(["boot", "--mock"])
        .env("COOK_ROOT", layout.root())
        .env("COOK_BOOT_MIN_UPTIME_SECS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn boot 2");
    let _guard = ChildGuard(child);
    let pid1 = wait_for_pid(&layout, None, Duration::from_secs(5));

    let mut ev_a_retry = ev_a.clone();
    ev_a_retry.ts_ms = ts + 500;
    inbox.push(&ev_a_retry).expect("push retry A");
    inbox
        .push(&Event::signal(
            "sig-r12-unrel",
            Address::try_new("system:qa1").expect("addr"),
            "qa",
            "R12_UNRELATED_SIGNAL",
            ts + 501,
        ))
        .expect("push unrelated");
    thread::sleep(Duration::from_millis(300));

    // Remove directory obstruction AND issue `cook ctl reload` while ledger stays absent for 500ms!
    fs::remove_dir(layout.consumed_ledger_path()).expect("remove obstruction dir");
    let reload = Command::new(&bin)
        .args(["ctl", "reload"])
        .env("COOK_ROOT", layout.root())
        .output()
        .expect("ctl reload");
    assert!(reload.status.success(), "cook ctl reload must succeed");
    let pid2 = wait_for_pid(&layout, Some(pid1), Duration::from_secs(5));
    assert_ne!(
        pid1, pid2,
        "graceful reload must respawn replacement kernel"
    );

    thread::sleep(Duration::from_millis(500));
    assert!(
        !layout.consumed_ledger_path().exists(),
        "replacement kernel MUST NOT create a substitute ledger during absent-ledger gap"
    );
    let log_during_gap = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
    assert_eq!(
        log_during_gap
            .matches("mock ack: R12_UNIQUE_A_EXEC")
            .count(),
        1,
        "retry A MUST NOT replay during reload gap: {log_during_gap}"
    );
    assert!(
        !log_during_gap.contains("R12_UNRELATED_SIGNAL"),
        "unrelated signal MUST stay deferred during reload gap: {log_during_gap}"
    );

    // Step 4: Restore intact ledger -> unrelated signal runs once, retry A stays suppressed!
    fs::rename(&saved_ledger, layout.consumed_ledger_path()).expect("restore intact ledger");
    let dl = Instant::now() + Duration::from_secs(6);
    while Instant::now() < dl
        && (!fs::read_to_string(layout.event_log_path())
            .unwrap_or_default()
            .contains("mock ack: R12_UNRELATED_SIGNAL")
            || inbox.count() > 0)
    {
        thread::sleep(Duration::from_millis(30));
    }
    thread::sleep(Duration::from_millis(150));
    let log_after = fs::read_to_string(layout.event_log_path()).unwrap_or_default();
    assert_eq!(
        log_after.matches("mock ack: R12_UNIQUE_A_EXEC").count(),
        1,
        "retry A must still have only 1 original execution after restore: {log_after}"
    );
    assert_eq!(
        log_after.matches("mock ack: R12_UNRELATED_SIGNAL").count(),
        1,
        "unrelated signal must execute exactly once after restore: {log_after}"
    );

    let _ = cook::store::signal_pid(_guard.0.id(), libc::SIGTERM);
    drop(_guard);
    let _ = fs::remove_dir_all(layout.root());
}
