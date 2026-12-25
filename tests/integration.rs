use rusqlite::params;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tether::db::Database;
use tether::paths::now_epoch_ms;
use uuid::Uuid;

struct TestEnv {
    dir: PathBuf,
    db_path: PathBuf,
    config_path: PathBuf,
    socket_path: PathBuf,
}

impl TestEnv {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tether-it-{name}-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir).expect("create test temp dir");
        Self {
            db_path: dir.join("tether.db"),
            config_path: dir.join("config.toml"),
            socket_path: dir.join("tether.sock"),
            dir,
        }
    }

    fn bin() -> &'static str {
        env!("CARGO_BIN_EXE_tether")
    }

    fn spawn_daemon(&self) -> DaemonGuard {
        self.spawn_daemon_with_env(&[])
    }

    fn spawn_daemon_with_env(&self, extra_env: &[(&str, &str)]) -> DaemonGuard {
        let mut cmd = Command::new(Self::bin());
        cmd.args([
            "--db",
            self.db_path.to_str().unwrap(),
            "--config",
            self.config_path.to_str().unwrap(),
            "--socket",
            self.socket_path.to_str().unwrap(),
            "daemon",
        ])
        .env("TETHER_NO_AUDIO", "1")
        .env("TETHER_NO_NOTIFY", "1")
        .env("TETHER_FORCE_AWAY", "0")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        let child = cmd.spawn().expect("spawn tether daemon");
        wait_for_socket(&self.socket_path, Duration::from_secs(5));
        DaemonGuard { child }
    }

    fn run_cli(&self, args: &[&str]) -> std::process::Output {
        let mut full_args = vec![
            "--db",
            self.db_path.to_str().unwrap(),
            "--config",
            self.config_path.to_str().unwrap(),
            "--socket",
            self.socket_path.to_str().unwrap(),
        ];
        full_args.extend_from_slice(args);
        Command::new(Self::bin())
            .args(&full_args)
            .output()
            .expect("run tether cli")
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct DaemonGuard {
    child: Child,
}

impl DaemonGuard {
    fn sigkill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_socket(socket_path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if UnixStream::connect(socket_path).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "daemon socket {} did not become ready in time",
        socket_path.display()
    );
}

#[test]
fn persistence_and_sigkill_crash_recovery() {
    let env = TestEnv::new("crash-recovery");
    let daemon1 = env.spawn_daemon();

    let start = Instant::now();
    let add_out = env.run_cli(&["timer", "add", "3s", "--label", "crash-test", "--json"]);
    assert!(
        add_out.status.success(),
        "timer add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let added: Value = serde_json::from_slice(&add_out.stdout).expect("valid json from add");
    let timer_id = added["timer"]["id"].as_str().expect("timer id").to_string();

    thread::sleep(Duration::from_millis(600));
    daemon1.sigkill();

    assert!(env.socket_path.exists(), "stale socket expected after SIGKILL");
    let _daemon2 = env.spawn_daemon();

    let stream = UnixStream::connect(&env.socket_path).expect("connect watch stream");
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let mut reader = BufReader::new(stream);

    let mut saw_fired = false;
    let mut saw_fired_snapshot = false;
    let mut line = String::new();

    while start.elapsed() < Duration::from_secs(7) {
        line.clear();
        let n = reader.read_line(&mut line).expect("read ndjson line");
        assert!(n > 0, "unexpected EOF while waiting for fired event");
        let msg: Value = serde_json::from_str(&line).expect("valid ndjson");
        match msg["type"].as_str() {
            Some("fired") if msg["timer_id"].as_str() == Some(timer_id.as_str()) => {
                assert_eq!(msg["label"].as_str(), Some("crash-test"));
                assert_eq!(msg["kind"].as_str(), Some("timer"));
                saw_fired = true;
            }
            Some("snapshot") => {
                if let Some(timers) = msg["timers"].as_array() {
                    if timers.iter().any(|t| {
                        t["id"].as_str() == Some(timer_id.as_str())
                            && t["state"].as_str() == Some("fired")
                    }) {
                        saw_fired_snapshot = true;
                    }
                }
            }
            _ => {}
        }
        if saw_fired && saw_fired_snapshot {
            break;
        }
    }

    let elapsed = start.elapsed();
    assert!(saw_fired, "did not receive fired event after crash recovery");
    assert!(
        saw_fired_snapshot,
        "did not receive snapshot showing timer state=fired"
    );
    assert!(
        elapsed >= Duration::from_millis(2800) && elapsed <= Duration::from_secs(6),
        "timer fired outside expected schedule window: {elapsed:?}"
    );
}

#[test]
fn suspend_overdue_recovery_emits_fired_with_overdue_ms() {
    let env = TestEnv::new("overdue-recovery");

    let now_ms = now_epoch_ms();
    let twelve_min_ms = 12 * 60 * 1000_i64;
    let target_at_ms = now_ms - twelve_min_ms;
    let timer_id = Uuid::now_v7().to_string();

    {
        let db = Database::open(&env.db_path).expect("open seed db");
        db.connection()
            .execute(
                "INSERT INTO timers
                    (id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                     fired_at_ms, snooze_count, source_task_id, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, 'reminder', 'overdue tea', 'running', 600000, 0, ?2,
                         NULL, 0, NULL, ?3, ?3, NULL)",
                params![timer_id, target_at_ms, target_at_ms - 600_000],
            )
            .expect("seed overdue running timer");
    }

    let _daemon = env.spawn_daemon();

    let mut stream = UnixStream::connect(&env.socket_path).expect("connect to daemon");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());

    let mut line = String::new();
    reader.read_line(&mut line).expect("read initial snapshot");
    let snap: Value = serde_json::from_str(&line).expect("parse snapshot");
    assert_eq!(snap["type"].as_str(), Some("snapshot"));
    let timers = snap["timers"].as_array().expect("timers array");
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0]["id"].as_str(), Some(timer_id.as_str()));
    assert_eq!(timers[0]["state"].as_str(), Some("fired"));
    assert_eq!(timers[0]["fired_at_ms"].as_i64(), Some(target_at_ms));
    let snap_overdue = timers[0]["overdue_ms"].as_i64().unwrap();
    assert!(
        snap_overdue >= 720_000,
        "expected snapshot overdue_ms >= 720000, got {snap_overdue}"
    );

    line.clear();
    reader.read_line(&mut line).expect("read fired event");
    let fired: Value = serde_json::from_str(&line).expect("parse fired event");
    assert_eq!(fired["type"].as_str(), Some("fired"));
    assert_eq!(fired["timer_id"].as_str(), Some(timer_id.as_str()));
    assert_eq!(fired["kind"].as_str(), Some("reminder"));
    assert_eq!(fired["label"].as_str(), Some("overdue tea"));
    assert_eq!(fired["fired_at_ms"].as_i64(), Some(target_at_ms));
    let event_overdue = fired["overdue_ms"].as_i64().unwrap();
    assert!(
        event_overdue >= 720_000,
        "expected fired event overdue_ms >= 720000, got {event_overdue}"
    );
    let alert_id = fired["alert_id"].as_str().expect("alert_id").to_string();

    let ack_req = json!({
        "op": "alert.ack",
        "req_id": "ack-1",
        "alert_id": alert_id,
    });
    writeln!(stream, "{ack_req}").unwrap();
    stream.flush().unwrap();

    line.clear();
    reader.read_line(&mut line).expect("read ack response");
    let ack_resp: Value = serde_json::from_str(&line).expect("parse ack response");
    assert_eq!(ack_resp["type"].as_str(), Some("response"));
    assert_eq!(ack_resp["req_id"].as_str(), Some("ack-1"));
    assert_eq!(ack_resp["ok"].as_bool(), Some(true));
    assert_eq!(ack_resp["data"]["acked"].as_bool(), Some(true));
}

#[test]
fn cli_and_protocol_full_lifecycle() {
    let env = TestEnv::new("cli-lifecycle");
    let _daemon = env.spawn_daemon();

    // Local parse
    let parse_out = env.run_cli(&["parse", "remindme 10 min tea"]);
    assert!(parse_out.status.success());
    let parsed: Value = serde_json::from_slice(&parse_out.stdout).expect("parse json");
    assert_eq!(parsed["intent"]["kind"].as_str(), Some("reminder"));
    assert_eq!(parsed["intent"]["label"].as_str(), Some("tea"));

    // Quick create timer
    let quick_out = env.run_cli(&["quick", "timer 5m pasta", "--json"]);
    assert!(quick_out.status.success());
    let q: Value = serde_json::from_slice(&quick_out.stdout).expect("quick json");
    let id = q["timer"]["id"].as_str().unwrap().to_string();
    let short = &id[..8];

    // Quick pomodoro now starts deep-50 focus in Phase 2!
    let pomo_out = env.run_cli(&["quick", "pomo 50/10", "--json"]);
    assert!(
        pomo_out.status.success(),
        "quick pomo failed: {}",
        String::from_utf8_lossy(&pomo_out.stderr)
    );
    let pomo_val: Value = serde_json::from_slice(&pomo_out.stdout).unwrap();
    assert_eq!(pomo_val["pomodoro"]["profile_name"].as_str(), Some("deep-50"));
    assert_eq!(pomo_val["pomodoro"]["phase"].as_str(), Some("focus"));
    assert_eq!(pomo_val["pomodoro"]["status"].as_str(), Some("running"));
    assert!(env.run_cli(&["pomo", "stop"]).status.success());

    // Timer lifecycle
    let pause_out = env.run_cli(&["timer", "pause", short, "--json"]);
    assert!(pause_out.status.success());
    let paused: Value = serde_json::from_slice(&pause_out.stdout).unwrap();
    assert_eq!(paused["timer"]["state"].as_str(), Some("paused"));

    let adj_plus = env.run_cli(&["timer", "adjust", short, "+1m", "--json"]);
    assert!(adj_plus.status.success());
    let adj_minus = env.run_cli(&["timer", "adjust", short, "-30s", "--json"]);
    assert!(adj_minus.status.success());
    let adjusted: Value = serde_json::from_slice(&adj_minus.stdout).unwrap();
    assert_eq!(adjusted["timer"]["duration_ms"].as_i64(), Some(330_000));

    let resume_out = env.run_cli(&["timer", "resume", short, "--json"]);
    assert!(resume_out.status.success());
    let resumed: Value = serde_json::from_slice(&resume_out.stdout).unwrap();
    assert_eq!(resumed["timer"]["state"].as_str(), Some("running"));

    let reset_out = env.run_cli(&["timer", "reset", short, "--json"]);
    assert!(reset_out.status.success());
    let reset: Value = serde_json::from_slice(&reset_out.stdout).unwrap();
    assert_eq!(reset["timer"]["state"].as_str(), Some("paused"));
    assert_eq!(reset["timer"]["remaining_ms"].as_i64(), Some(330_000));

    let snooze_out = env.run_cli(&["timer", "snooze", short, "2m", "--json"]);
    assert!(snooze_out.status.success());
    let snoozed: Value = serde_json::from_slice(&snooze_out.stdout).unwrap();
    assert_eq!(snoozed["timer"]["state"].as_str(), Some("running"));
    assert_eq!(snoozed["timer"]["snooze_count"].as_i64(), Some(1));

    let status_out = env.run_cli(&["status", "--json"]);
    assert!(status_out.status.success());
    let st: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(st["protocol"].as_u64(), Some(1));
    assert_eq!(st["timers"].as_array().unwrap().len(), 1);
    assert!(st["pomodoro"].is_object());
    assert!(st["todo_lists"].is_array());
    assert!(st["config"]["presets_minutes"].is_array());

    let list_out = env.run_cli(&["timer", "list", "--json"]);
    assert!(list_out.status.success());
    let list: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);

    let dismiss_out = env.run_cli(&["timer", "dismiss", short, "--json"]);
    assert!(dismiss_out.status.success());
    let list_after = env.run_cli(&["timer", "list", "--json"]);
    let list_after_val: Value = serde_json::from_slice(&list_after.stdout).unwrap();
    assert_eq!(list_after_val.as_array().unwrap().len(), 0);

    let del_out = env.run_cli(&["timer", "delete", &id, "--json"]);
    assert!(del_out.status.success());
    assert!(env.config_path.exists());

    // Todo lists & tasks lifecycle
    let ladd = env.run_cli(&["list", "add", "Work", "--json"]);
    assert!(ladd.status.success());
    let tadd = env.run_cli(&[
        "task",
        "add",
        "Design TimerCard",
        "--list",
        "work",
        "--priority",
        "2",
        "--pomos",
        "3",
        "--json",
    ]);
    assert!(tadd.status.success());
    let task: Value = serde_json::from_slice(&tadd.stdout).unwrap();
    let tid = task["task"]["id"].as_str().unwrap().to_string();
    assert_eq!(task["task"]["priority"].as_i64(), Some(2));
    assert_eq!(task["task"]["estimated_pomos"].as_i64(), Some(3));

    let ttoggle = env.run_cli(&["task", "toggle", &tid[..8], "--json"]);
    assert!(ttoggle.status.success());
    let toggled: Value = serde_json::from_slice(&ttoggle.stdout).unwrap();
    assert_eq!(toggled["task"]["completed"].as_bool(), Some(true));

    // Built-in inbox cannot be deleted
    assert!(!env.run_cli(&["list", "delete", "inbox"]).status.success());

    // Verify watch + ping + dnd broadcast
    let mut watch_child = Command::new(TestEnv::bin())
        .args(["--socket", env.socket_path.to_str().unwrap(), "watch"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tether watch");

    let mut watch_reader = BufReader::new(watch_child.stdout.take().unwrap());
    let mut wline = String::new();
    watch_reader
        .read_line(&mut wline)
        .expect("watch initial snapshot");
    let wsnap: Value = serde_json::from_str(&wline).expect("valid watch snapshot json");
    assert_eq!(wsnap["type"].as_str(), Some("snapshot"));
    assert_eq!(wsnap["dnd"].as_bool(), Some(false));

    let mut raw_sock = UnixStream::connect(&env.socket_path).expect("raw socket");
    raw_sock
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut raw_reader = BufReader::new(raw_sock.try_clone().unwrap());
    let mut rline = String::new();
    raw_reader.read_line(&mut rline).unwrap();

    writeln!(raw_sock, r#"{{"op":"ping","req_id":"p1"}}"#).unwrap();
    rline.clear();
    raw_reader.read_line(&mut rline).unwrap();
    let ping_resp: Value = serde_json::from_str(&rline).unwrap();
    assert_eq!(ping_resp["ok"].as_bool(), Some(true));
    assert_eq!(ping_resp["data"]["pong"].as_bool(), Some(true));

    writeln!(
        raw_sock,
        r#"{{"op":"client.set_dnd","req_id":"d1","dnd":true}}"#
    )
    .unwrap();

    wline.clear();
    watch_reader
        .read_line(&mut wline)
        .expect("watch dnd snapshot");
    let wsnap2: Value = serde_json::from_str(&wline).expect("valid dnd snapshot");
    assert_eq!(wsnap2["type"].as_str(), Some("snapshot"));
    assert_eq!(wsnap2["dnd"].as_bool(), Some(true));

    let _ = watch_child.kill();
    let _ = watch_child.wait();
}

#[test]
fn pomodoro_timerfd_completion_linked_task_and_dnd_visual_only() {
    let env = TestEnv::new("pomo-dnd");
    let _daemon = env.spawn_daemon();

    // Add task
    let tadd = env.run_cli(&["task", "add", "Write socket spec", "--pomos", "2", "--json"]);
    assert!(tadd.status.success());
    let task_val: Value = serde_json::from_slice(&tadd.stdout).unwrap();
    let task_id = task_val["task"]["id"].as_str().unwrap().to_string();

    // Enable DND (default config: pomodoro_visual_only = true)
    assert!(env.run_cli(&["dnd", "on"]).status.success());

    // Upsert a 1-second test Pomodoro profile and start it linked to the task
    let mut sock = UnixStream::connect(&env.socket_path).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(sock.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap(); // initial snapshot

    let upsert = json!({
        "op": "pomo.profile.upsert",
        "req_id": "up1",
        "name": "fast-it",
        "focus_sec": 1,
        "short_break_sec": 1,
        "long_break_sec": 2,
        "cycles_before_long": 2
    });
    writeln!(sock, "{upsert}").unwrap();

    let start = json!({
        "op": "pomo.start",
        "req_id": "st1",
        "profile": "fast-it",
        "task_id": task_id
    });
    writeln!(sock, "{start}").unwrap();
    sock.flush().unwrap();

    // Wait for timerfd-driven Pomodoro fired event + updated snapshot
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_pomo_fired = false;
    let mut saw_task_incremented = false;

    while Instant::now() < deadline {
        line.clear();
        let n = reader.read_line(&mut line).expect("read stream");
        assert!(n > 0);
        let msg: Value = serde_json::from_str(&line).unwrap();
        if msg["type"].as_str() == Some("fired") && msg["kind"].as_str() == Some("pomodoro") {
            assert_eq!(msg["phase"].as_str(), Some("focus"));
            assert_eq!(msg["next_phase"].as_str(), Some("short_break"));
            assert_eq!(
                msg["visual_only"].as_bool(),
                Some(true),
                "DND must mark pomodoro alert visual_only=true"
            );
            saw_pomo_fired = true;
        }
        if msg["type"].as_str() == Some("snapshot") {
            let pomo = &msg["pomodoro"];
            if pomo["status"].as_str() == Some("awaiting_next")
                && pomo["phase"].as_str() == Some("short_break")
                && pomo["completed_focus_today"].as_i64() == Some(1)
            {
                if let Some(tasks) = msg["tasks"].as_array() {
                    if tasks.iter().any(|t| {
                        t["id"].as_str() == Some(task_id.as_str())
                            && t["completed_pomos"].as_i64() == Some(1)
                    }) {
                        saw_task_incremented = true;
                    }
                }
            }
        }
        if saw_pomo_fired && saw_task_incremented {
            break;
        }
    }

    assert!(saw_pomo_fired, "expected pomodoro fired event");
    assert!(
        saw_task_incremented,
        "expected linked task completed_pomos == 1 and today stats updated"
    );
}

#[test]
fn away_lock_hook_executes_with_tether_env_vars() {
    let env = TestEnv::new("away-hook");
    let hook_out = env.dir.join("away_hook_output.txt");

    let cfg = format!(
        r#"presets_minutes = [5, 10]
auto_open = "never"

[dnd]
timers_alert = true
reminders_alert = true
pomodoro_visual_only = true

[away]
detect_lock = true
on_away_alert_cmd = "printf '%s|%s|%s' \"$TETHER_KIND\" \"$TETHER_TITLE\" \"$TETHER_BODY\" > {}"

[sound]
muted = true
volume = 0.85
custom_dir = ""
"#,
        hook_out.display()
    );
    fs::write(&env.config_path, cfg).expect("write test config");

    // Launch daemon with forced away state
    let _daemon = env.spawn_daemon_with_env(&[("TETHER_FORCE_AWAY", "1")]);

    let stream = UnixStream::connect(&env.socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let mut reader = BufReader::new(stream);

    // Trigger 1-second reminder
    let out = env.run_cli(&["timer", "add", "1s", "--reminder", "--label", "check oven"]);
    assert!(out.status.success());

    // Wait for fired event with away == true
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_away_fired = false;
    let mut line = String::new();
    while Instant::now() < deadline {
        line.clear();
        reader.read_line(&mut line).expect("read line");
        let msg: Value = serde_json::from_str(&line).unwrap();
        if msg["type"].as_str() == Some("fired") && msg["kind"].as_str() == Some("reminder") {
            assert_eq!(msg["away"].as_bool(), Some(true));
            assert_eq!(msg["visual_only"].as_bool(), Some(false));
            saw_away_fired = true;
            break;
        }
    }
    assert!(saw_away_fired, "expected fired reminder with away=true");

    // Wait briefly for async hook shell command to write output file
    let hook_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < hook_deadline && !hook_out.exists() {
        thread::sleep(Duration::from_millis(25));
    }
    let content = fs::read_to_string(&hook_out).expect("away hook wrote output file");
    assert_eq!(content, "reminder|Reminder|check oven");
}

#[test]
fn website_blocker_reconciles_with_focus_mode_pomodoro_and_shutdown() {
    let env = TestEnv::new("website-blocker");
    let fake_hosts = env.dir.join("hosts");
    let base_hosts = "127.0.0.1 localhost\n::1 localhost\n";
    fs::write(&fake_hosts, base_hosts).expect("seed fake hosts");

    let helper_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("tether-hosts-helper");
    assert!(helper_path.exists(), "helper script must exist");

    let daemon = env.spawn_daemon_with_env(&[
        ("TETHER_HOSTS_HELPER", helper_path.to_str().unwrap()),
        ("TETHER_HOSTS_NO_SUDO", "1"),
        ("TETHER_HOSTS_FILE", fake_hosts.to_str().unwrap()),
    ]);

    // 1. Add blocked domains via /block quick command (still idle -> hosts unchanged)
    let out = env.run_cli(&["quick", "/block https://www.youtube.com reddit.com", "--json"]);
    assert!(
        out.status.success(),
        "/block failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let snap_idle: Value =
        serde_json::from_slice(&env.run_cli(&["status", "--json"]).stdout).unwrap();
    assert_eq!(snap_idle["blocker"]["helper_ready"].as_bool(), Some(true));
    assert_eq!(snap_idle["blocker"]["active"].as_bool(), Some(false));
    assert_eq!(fs::read_to_string(&fake_hosts).unwrap(), base_hosts);

    // 2. Turn Focus Mode ON -> hosts file gets blocked entries
    let out = env.run_cli(&["quick", "/focus on", "--json"]);
    assert!(out.status.success());
    let hosts_on = fs::read_to_string(&fake_hosts).unwrap();
    assert!(hosts_on.contains("# >>> TETHER FOCUS BLOCK >>>"));
    assert!(hosts_on.contains("0.0.0.0 youtube.com"));
    assert!(hosts_on.contains("0.0.0.0 www.youtube.com"));
    assert!(hosts_on.contains("0.0.0.0 reddit.com"));

    // 3. Turn Focus Mode OFF -> hosts file cleanly restored
    let out = env.run_cli(&["quick", "/focus off", "--json"]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&fake_hosts).unwrap(), base_hosts);

    // 4. Start Pomodoro Focus -> hosts file gets blocked entries
    let out = env.run_cli(&["quick", "/pomo", "--json"]);
    assert!(out.status.success());
    let hosts_pomo = fs::read_to_string(&fake_hosts).unwrap();
    assert!(hosts_pomo.contains("0.0.0.0 youtube.com"));

    // 5. Pause Pomodoro -> unblocks cleanly
    let out = env.run_cli(&["pomo", "pause", "--json"]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&fake_hosts).unwrap(), base_hosts);

    // 6. Resume Pomodoro -> blocks again, then SIGTERM shutdown cleans up hosts!
    let out = env.run_cli(&["pomo", "resume", "--json"]);
    assert!(out.status.success());
    assert!(fs::read_to_string(&fake_hosts)
        .unwrap()
        .contains("0.0.0.0 youtube.com"));

    drop(daemon);
    assert_eq!(
        fs::read_to_string(&fake_hosts).unwrap(),
        base_hosts,
        "daemon shutdown must clear /etc/hosts focus block"
    );
}

#[test]
fn silent_countdowns_calendar_and_custom_lifecycle() {
    let env = TestEnv::new("silent-countdowns");
    let cal_path = env.dir.join("calendar-events.json");
    let cal_json = r#"{
        "2020-01-01": ["Past Event"],
        "2099-05-10": ["[Holiday] Future Holiday", "Future Exam"],
        "2099-06-20": ["Summer Trip"]
    }"#;
    fs::write(&cal_path, cal_json).unwrap();

    // Point daemon config to our temp calendar-events.json with include_holidays = false
    let cfg_toml = format!(
        "[calendar]\nevents_json_path = \"{}\"\ninclude_holidays = false\nmax_events = 10\n",
        cal_path.display()
    );
    fs::write(&env.config_path, cfg_toml).unwrap();

    let _daemon = env.spawn_daemon();

    // 1. Initial status should include only non-holiday upcoming calendar events
    let st_out = env.run_cli(&["status", "--json"]);
    assert!(st_out.status.success());
    let st: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    let cds = st["countdowns"].as_array().expect("countdowns array");
    assert_eq!(cds.len(), 2);
    assert_eq!(cds[0]["label"].as_str(), Some("Future Exam"));
    assert_eq!(cds[0]["source"].as_str(), Some("calendar"));
    assert_eq!(cds[1]["label"].as_str(), Some("Summer Trip"));
    let exam_key = cds[0]["id"].as_str().unwrap().to_string();

    // 2. Add custom silent countdown via `/cd` in quick command (earlier than 2099-05-10)
    let add_out = env.run_cli(&["quick", "/cd 2099-02-01 14:30 Launch Day", "--json"]);
    assert!(
        add_out.status.success(),
        "quick /cd failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let added: Value = serde_json::from_slice(&add_out.stdout).unwrap();
    assert_eq!(added["countdown"]["label"].as_str(), Some("Launch Day"));
    assert_eq!(added["countdown"]["has_time"].as_bool(), Some(true));
    assert_eq!(added["countdown"]["source"].as_str(), Some("custom"));

    // 3. List should merge chronologically: Launch Day (Feb) < Future Exam (May) < Summer Trip (Jun)
    let list_out = env.run_cli(&["countdown", "list", "--json"]);
    assert!(list_out.status.success());
    let list_val: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let list = list_val["countdowns"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["label"].as_str(), Some("Launch Day"));
    assert_eq!(list[1]["label"].as_str(), Some("Future Exam"));
    assert_eq!(list[2]["label"].as_str(), Some("Summer Trip"));

    // 4. Hide calendar event locally -> excluded from list, hidden count becomes 1
    let hide_out = env.run_cli(&["countdown", "hide", &exam_key, "--json"]);
    assert!(hide_out.status.success());
    let list_after_hide: Value =
        serde_json::from_slice(&env.run_cli(&["countdown", "list", "--json"]).stdout).unwrap();
    assert_eq!(list_after_hide["countdowns"].as_array().unwrap().len(), 2);
    assert_eq!(
        list_after_hide["hidden_calendar_countdowns"].as_u64(),
        Some(1)
    );

    // 5. Unhide all restores it
    let unhide_out = env.run_cli(&["countdown", "unhide-all", "--json"]);
    assert!(unhide_out.status.success());
    let list_after_unhide: Value =
        serde_json::from_slice(&env.run_cli(&["countdown", "list", "--json"]).stdout).unwrap();
    assert_eq!(list_after_unhide["countdowns"].as_array().unwrap().len(), 3);
    assert_eq!(
        list_after_unhide["hidden_calendar_countdowns"].as_u64(),
        Some(0)
    );

    // 6. Remove custom countdown via `/rm Launch`
    let rm_out = env.run_cli(&["quick", "/rm Launch", "--json"]);
    assert!(rm_out.status.success());
    let list_after_rm: Value =
        serde_json::from_slice(&env.run_cli(&["countdown", "list", "--json"]).stdout).unwrap();
    assert_eq!(list_after_rm["countdowns"].as_array().unwrap().len(), 2);

    // 7. Verify adding a today custom countdown never fires an alarm (timers stays empty)
    let today_out = env.run_cli(&["quick", "/cd today Silent Today Event", "--json"]);
    assert!(today_out.status.success());
    let st2: Value =
        serde_json::from_slice(&env.run_cli(&["status", "--json"]).stdout).unwrap();
    assert_eq!(st2["timers"].as_array().unwrap().len(), 0);
    let cds2 = st2["countdowns"].as_array().unwrap();
    assert_eq!(cds2[0]["label"].as_str(), Some("Silent Today Event"));
    assert_eq!(cds2[0]["is_today"].as_bool(), Some(true));
}
