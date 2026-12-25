use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::alerts::{
    dispatch_alert, ensure_builtin_sounds, play_kind_sound_async, AlertEvent, AlertKind,
};
use crate::blocker::{BlockerSnapshot, HostsBlocker};
use crate::config::Config;
use crate::db::{
    Database, NewTaskInput, PomodoroConfigPatch, PomodoroMode, PomodoroPhase, PomodoroProfile,
    PomodoroStateRecord, PomodoroStatus, TaskPatch, TimerKind, TimerState,
};
use crate::parser::{
    format_duration_human, month_short, parse_input, LocalDateTime, ManageAction, ParsedIntent,
    SystemLocalTz, TimeZone,
};
use crate::paths::{now_epoch_ms, AppPaths};
use crate::protocol::{
    parse_client_request, ClientOp, CountdownSnapshot, CountdownSource, PomodoroSnapshot,
    RecurrenceSnapshot, ServerMessage, SnapshotPayload, TimerSnapshot, UiConfigSnapshot,
    PROTOCOL_VERSION,
};

const MAX_READ_LINE_BYTES: usize = 64 * 1024;
const MAX_WRITE_BUF_BYTES: usize = 1024 * 1024;

struct OwnedFd(RawFd);

impl OwnedFd {
    fn raw(&self) -> RawFd {
        self.0
    }
}

impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
        }
    }
}

struct SocketCleanup(PathBuf);

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct ClientConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    write_buf: VecDeque<u8>,
    want_write: bool,
    closed: bool,
}

impl ClientConn {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            read_buf: Vec::with_capacity(512),
            write_buf: VecDeque::with_capacity(1024),
            want_write: false,
            closed: false,
        }
    }

    fn queue_bytes(&mut self, data: &[u8]) {
        if self.closed {
            return;
        }
        if self.write_buf.len() + data.len() > MAX_WRITE_BUF_BYTES {
            self.closed = true;
            return;
        }
        self.write_buf.extend(data);
        self.flush_nonblocking();
    }

    fn flush_nonblocking(&mut self) {
        while !self.write_buf.is_empty() && !self.closed {
            let (first, _) = self.write_buf.as_slices();
            if first.is_empty() {
                self.write_buf.make_contiguous();
                continue;
            }
            match self.stream.write(first) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => {
                    self.write_buf.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    continue;
                }
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct PendingAlert {
    alert_id: String,
    timer_id: String,
    kind: AlertKind,
    label: String,
    fired_at_ms: i64,
    visual_only: bool,
    away: bool,
    phase: Option<PomodoroPhase>,
    next_phase: Option<PomodoroPhase>,
    prog_prompt: Option<String>,
    prog_elapsed_sec: Option<i64>,
    prog_max_sec: Option<i64>,
    prog_chunk_sec: Option<i64>,
}

const ALARM_BURST_INTERVAL_MS: i64 = 1_150;
const ALARM_SAFETY_CAP_MS: i64 = 30_000;

struct DaemonState {
    db: Database,
    config: Config,
    sounds_dir: PathBuf,
    dnd: bool,
    focus_mode: bool,
    blocker: HostsBlocker,
    epfd: OwnedFd,
    timerfd: OwnedFd,
    alarm_timerfd: OwnedFd,
    midnight_timerfd: OwnedFd,
    calendar_inotify_fd: Option<OwnedFd>,
    calendar_events_path: Option<PathBuf>,
    alarm_until_ms: Option<i64>,
    active_audio_pids: Vec<libc::pid_t>,
    clients: HashMap<RawFd, ClientConn>,
    pending_alerts: Vec<PendingAlert>,
}

fn expand_tilde_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        if home.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
        return Some(PathBuf::from(format!("{home}/{rest}")));
    }
    Some(PathBuf::from(trimmed))
}

fn local_day_bounds_ms(epoch_ms: i64) -> (i64, i64) {
    let tz = SystemLocalTz;
    let dt = tz.from_epoch_ms(epoch_ms);
    let midnight = LocalDateTime {
        year: dt.year,
        month: dt.month,
        day: dt.day,
        hour: 0,
        minute: 0,
        second: 0,
    };
    let start = tz.to_epoch_ms(midnight).unwrap_or(epoch_ms - 86_400_000);
    let end = tz
        .next_day_at(midnight, 0, 0, 0)
        .map(|(_, ms)| ms)
        .unwrap_or(start + 86_400_000);
    (start, end)
}

fn format_countdown_date_label(target_at_ms: i64, has_time: bool, now_year: i32) -> String {
    let dt = SystemLocalTz.from_epoch_ms(target_at_ms);
    let date_part = if dt.year != now_year {
        format!("{} {}, {}", month_short(dt.month), dt.day, dt.year)
    } else {
        format!("{} {}", month_short(dt.month), dt.day)
    };
    if has_time {
        format!("{date_part} · {:02}:{:02}", dt.hour, dt.minute)
    } else {
        date_part
    }
}

fn local_day_start_ms(now_ms: i64) -> i64 {
    let tz = SystemLocalTz;
    let dt = tz.from_epoch_ms(now_ms);
    let midnight = LocalDateTime {
        year: dt.year,
        month: dt.month,
        day: dt.day,
        hour: 0,
        minute: 0,
        second: 0,
    };
    tz.to_epoch_ms(midnight).unwrap_or(now_ms - 86_400_000)
}

impl DaemonState {
    fn build_pomo_snapshot(
        &self,
        state: &PomodoroStateRecord,
        profile: &PomodoroProfile,
        now_ms: i64,
    ) -> Result<PomodoroSnapshot, String> {
        let linked_title = state
            .linked_task_id
            .as_deref()
            .and_then(|id| self.db.resolve_task(id).ok())
            .map(|t| t.title);
        let stats = self.db.pomodoro_today_stats(local_day_start_ms(now_ms))?;
        Ok(PomodoroSnapshot::build(
            state,
            profile,
            linked_title,
            stats,
            now_ms,
        ))
    }

    fn sync_calendar(
        &self,
        path_override: Option<&str>,
        now_ms: i64,
    ) -> Result<(usize, usize), String> {
        let raw_paths: Vec<String> = match path_override {
            Some(p) => vec![p.to_string()],
            None => {
                if self.config.calendar.paths.is_empty() {
                    return Err(
                        "no calendar paths configured — pass a path like '/import ~/cal.ics' or set [calendar].paths in config.toml"
                            .to_string(),
                    );
                }
                self.config.calendar.paths.clone()
            }
        };

        let home = std::env::var("HOME").unwrap_or_default();
        let mut all_events = Vec::new();
        for raw in &raw_paths {
            let expanded = if let Some(rest) = raw.strip_prefix("~/") {
                format!("{home}/{rest}")
            } else {
                raw.clone()
            };
            let events = crate::calendar::load_events_from_path(
                std::path::Path::new(&expanded),
                &SystemLocalTz,
            )?;
            all_events.extend(events);
        }

        self.db.sync_calendar_events(
            &all_events,
            self.config.calendar.lead_minutes,
            self.config.calendar.lookahead_days,
            now_ms,
        )
    }

    fn reconcile_blocker(&mut self) {
        let pomo_focusing = self
            .db
            .get_pomodoro_state()
            .map(|(st, _)| {
                st.status == PomodoroStatus::Running && st.phase == PomodoroPhase::Focus
            })
            .unwrap_or(false);
        let should_block = self.focus_mode || pomo_focusing;
        let domains = self.db.enabled_blocked_domains().unwrap_or_default();
        self.blocker.reconcile(should_block, &domains);
    }

    fn build_blocker_snapshot(&self) -> Result<BlockerSnapshot, String> {
        let sites = self.db.list_blocked_sites()?;
        Ok(BlockerSnapshot {
            active: self.blocker.is_active(),
            helper_ready: self.blocker.is_helper_ready(),
            last_error: self.blocker.last_error().map(ToOwned::to_owned),
            sites,
        })
    }

    fn build_countdowns_snapshot(
        &self,
        now_ms: i64,
    ) -> Result<(Vec<CountdownSnapshot>, usize), String> {
        let tz = SystemLocalTz;
        let now_dt = tz.from_epoch_ms(now_ms);
        let (today_start_ms, _) = local_day_bounds_ms(now_ms);

        let hidden_keys: HashSet<String> = self
            .db
            .list_hidden_calendar_countdowns()?
            .into_iter()
            .collect();

        let mut calendar_items: Vec<CountdownSnapshot> = Vec::new();
        let mut hidden_count: usize = 0;

        if let Some(ref cal_path) = self.calendar_events_path {
            if let Ok(events) = crate::calendar::load_quickshell_calendar_events(
                cal_path,
                self.config.calendar.include_holidays,
                &tz,
            ) {
                for ev in events {
                    if now_ms >= ev.day_end_ms {
                        continue;
                    }
                    if hidden_keys.contains(&ev.event_key) {
                        hidden_count += 1;
                        continue;
                    }
                    let (ev_day_start, _) = local_day_bounds_ms(ev.target_at_ms);
                    calendar_items.push(CountdownSnapshot {
                        id: ev.event_key,
                        source: CountdownSource::Calendar,
                        label: ev.title,
                        target_at_ms: ev.target_at_ms,
                        has_time: false,
                        date_label: format_countdown_date_label(ev.target_at_ms, false, now_dt.year),
                        is_today: ev_day_start == today_start_ms,
                    });
                }
            }
        }

        calendar_items.sort_by(|a, b| {
            a.target_at_ms
                .cmp(&b.target_at_ms)
                .then_with(|| a.label.cmp(&b.label))
        });
        let max_events = self.config.calendar.max_events;
        if max_events > 0 && calendar_items.len() > max_events {
            calendar_items.truncate(max_events);
        }

        let mut combined = calendar_items;
        for rec in self.db.list_countdowns()? {
            let (rec_day_start, rec_day_end) = local_day_bounds_ms(rec.target_at_ms);
            if now_ms >= rec_day_end {
                continue;
            }
            combined.push(CountdownSnapshot {
                id: rec.id,
                source: CountdownSource::Custom,
                label: rec.label,
                target_at_ms: rec.target_at_ms,
                has_time: rec.has_time,
                date_label: format_countdown_date_label(
                    rec.target_at_ms,
                    rec.has_time,
                    now_dt.year,
                ),
                is_today: rec_day_start == today_start_ms,
            });
        }

        combined.sort_by(|a, b| {
            a.target_at_ms
                .cmp(&b.target_at_ms)
                .then_with(|| a.label.cmp(&b.label))
        });

        Ok((combined, hidden_count))
    }

    fn sync_midnight_timerfd(&self, now_ms: i64, has_countdowns: bool) {
        let its = if has_countdowns {
            let (_, tomorrow_start_ms) = local_day_bounds_ms(now_ms);
            // Fire 1 second after local midnight so local_day_bounds_ms cleanly advances
            let fire_ms = tomorrow_start_ms + 1000;
            libc::itimerspec {
                it_interval: libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
                it_value: libc::timespec {
                    tv_sec: fire_ms / 1000,
                    tv_nsec: (fire_ms % 1000) * 1_000_000,
                },
            }
        } else {
            libc::itimerspec {
                it_interval: libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
                it_value: libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
            }
        };
        let flags = if has_countdowns {
            libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET
        } else {
            0
        };
        unsafe {
            libc::timerfd_settime(
                self.midnight_timerfd.raw(),
                flags,
                &its,
                std::ptr::null_mut(),
            );
        }
    }

    fn drain_fd_u64(fd: RawFd) {
        let mut val: u64 = 0;
        loop {
            let rc = unsafe {
                libc::read(
                    fd,
                    (&mut val as *mut u64).cast::<libc::c_void>(),
                    std::mem::size_of::<u64>(),
                )
            };
            if rc <= 0 {
                break;
            }
        }
    }

    fn drain_inotify(&self) {
        if let Some(ref ifd) = self.calendar_inotify_fd {
            let mut buf = [0u8; 4096];
            loop {
                let rc = unsafe {
                    libc::read(
                        ifd.raw(),
                        buf.as_mut_ptr().cast::<libc::c_void>(),
                        buf.len(),
                    )
                };
                if rc <= 0 {
                    break;
                }
            }
        }
    }

    fn build_snapshot(&self, now_ms: i64) -> Result<SnapshotPayload, String> {
        let records = self.db.list_active_timers()?;
        let timers: Vec<TimerSnapshot> = records
            .iter()
            .map(|r| TimerSnapshot::from_record(r, now_ms))
            .collect();
        let rec_records = self.db.list_recurrences(true)?;
        let recurrences: Vec<RecurrenceSnapshot> = rec_records
            .iter()
            .map(RecurrenceSnapshot::from_record)
            .collect();
        let (countdowns, hidden_calendar_countdowns) = self.build_countdowns_snapshot(now_ms)?;
        self.sync_midnight_timerfd(now_ms, !countdowns.is_empty());
        let (pomo_state, pomo_profile) = self.db.get_pomodoro_state()?;
        let pomodoro = self.build_pomo_snapshot(&pomo_state, &pomo_profile, now_ms)?;
        let pomodoro_profiles = self.db.list_pomodoro_profiles()?;
        let todo_lists = self.db.list_todo_lists()?;
        let tasks = self.db.list_tasks(None, true)?;
        let blocker = self.build_blocker_snapshot()?;
        let next_target_ms = self.db.earliest_running_target()?;

        Ok(SnapshotPayload {
            protocol: PROTOCOL_VERSION,
            server_time_ms: now_ms,
            dnd: self.dnd,
            focus_mode: self.focus_mode,
            blocker,
            timers,
            recurrences,
            countdowns,
            hidden_calendar_countdowns,
            pomodoro,
            pomodoro_profiles,
            todo_lists,
            tasks,
            config: UiConfigSnapshot::from_config(&self.config),
            next_target_ms,
        })
    }

    fn sync_timerfd(&mut self) -> Result<(), String> {
        let next_target = self.db.earliest_running_target()?;
        match next_target {
            Some(target_ms) => {
                let (tv_sec, tv_nsec) = if target_ms <= 0 {
                    (0, 1)
                } else {
                    (target_ms / 1000, (target_ms % 1000) * 1_000_000)
                };
                let its = libc::itimerspec {
                    it_interval: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                    it_value: libc::timespec { tv_sec, tv_nsec },
                };
                let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
                let rc = unsafe {
                    libc::timerfd_settime(self.timerfd.raw(), flags, &its, std::ptr::null_mut())
                };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    return Err(format!("timerfd_settime(arm) failed: {err}"));
                }
            }
            None => {
                let its = libc::itimerspec {
                    it_interval: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                    it_value: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                };
                let rc = unsafe {
                    libc::timerfd_settime(self.timerfd.raw(), 0, &its, std::ptr::null_mut())
                };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    return Err(format!("timerfd_settime(disarm) failed: {err}"));
                }
            }
        }
        Ok(())
    }

    fn drain_timerfd(&self) {
        let mut expirations: u64 = 0;
        loop {
            let rc = unsafe {
                libc::read(
                    self.timerfd.raw(),
                    (&mut expirations as *mut u64).cast::<libc::c_void>(),
                    std::mem::size_of::<u64>(),
                )
            };
            if rc < 0 {
                let err = io::Error::last_os_error();
                let raw = err.raw_os_error().unwrap_or(0);
                if raw == libc::EAGAIN || raw == libc::ECANCELED {
                    break;
                }
                if raw == libc::EINTR {
                    continue;
                }
                break;
            }
            if rc == 0 {
                break;
            }
        }
    }

    fn arm_alarm_loop(&mut self, now_ms: i64) {
        self.alarm_until_ms = Some(now_ms + ALARM_SAFETY_CAP_MS);
        let its = libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: ALARM_BURST_INTERVAL_MS / 1000,
                tv_nsec: (ALARM_BURST_INTERVAL_MS % 1000) * 1_000_000,
            },
            it_value: libc::timespec {
                tv_sec: ALARM_BURST_INTERVAL_MS / 1000,
                tv_nsec: (ALARM_BURST_INTERVAL_MS % 1000) * 1_000_000,
            },
        };
        unsafe {
            libc::timerfd_settime(self.alarm_timerfd.raw(), 0, &its, std::ptr::null_mut());
        }
    }

    fn stop_alarm_loop(&mut self) {
        self.alarm_until_ms = None;
        let its = libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
        };
        unsafe {
            libc::timerfd_settime(self.alarm_timerfd.raw(), 0, &its, std::ptr::null_mut());
        }
        for pid in self.active_audio_pids.drain(..) {
            if pid > 0 {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
    }

    fn stop_alarm_if_no_fired_timers(&mut self) {
        let has_fired = self
            .db
            .list_active_timers()
            .map(|list| {
                list.iter()
                    .any(|t| t.state == TimerState::Fired && t.kind == TimerKind::Timer)
            })
            .unwrap_or(false);
        if !has_fired {
            self.stop_alarm_loop();
        }
    }

    fn handle_alarm_tick(&mut self) {
        let mut expirations: u64 = 0;
        unsafe {
            libc::read(
                self.alarm_timerfd.raw(),
                (&mut expirations as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            );
        }

        let now_ms = now_epoch_ms();
        let expired_cap = match self.alarm_until_ms {
            Some(until) => now_ms >= until,
            None => true,
        };
        let has_fired_timer = self
            .db
            .list_active_timers()
            .map(|list| {
                list.iter()
                    .any(|t| t.state == TimerState::Fired && t.kind == TimerKind::Timer)
            })
            .unwrap_or(false);

        if expired_cap || !has_fired_timer || self.config.sound.muted {
            self.stop_alarm_loop();
            return;
        }

        if let Some(pid) = play_kind_sound_async(AlertKind::Timer, &self.config, &self.sounds_dir) {
            self.active_audio_pids.push(pid as libc::pid_t);
            if self.active_audio_pids.len() > 8 {
                self.active_audio_pids.drain(..4);
            }
        }
    }

    /// Process all due timers/reminders AND due Pomodoro phase, dispatch alerts, broadcast frames, and re-arm timerfd.
    fn process_due_work(&mut self) -> Result<usize, String> {
        let now_ms = now_epoch_ms();
        let mut fired_timers = self.db.fire_due_timers(now_ms)?;
        let fired_recs = self.db.fire_due_recurrences(now_ms, &SystemLocalTz)?;
        for (timer_rec, _, _) in fired_recs {
            fired_timers.push(timer_rec);
        }
        let fired_pomo = self.db.fire_due_pomodoro(now_ms)?;
        let has_ui_clients = !self.clients.is_empty();

        let mut total_fired = 0;
        let mut frames = Vec::new();
        let mut should_loop_kitchen_alarm = false;

        for rec in &fired_timers {
            total_fired += 1;
            let fired_at_ms = rec.fired_at_ms.or(rec.target_at_ms).unwrap_or(now_ms);
            let overdue_ms = (now_ms - fired_at_ms).max(0);
            let alert_id = Uuid::now_v7().to_string();
            let kind = match rec.kind {
                TimerKind::Timer => AlertKind::Timer,
                TimerKind::Reminder => AlertKind::Reminder,
            };
            let title = match kind {
                AlertKind::Timer => "Timer finished".to_string(),
                AlertKind::Reminder => "Reminder".to_string(),
                AlertKind::Pomodoro => "Pomodoro".to_string(),
            };
            let body = if rec.label.is_empty() {
                if overdue_ms >= 60_000 {
                    format!("Finished {} ago", format_duration_human(overdue_ms))
                } else {
                    "Time is up".to_string()
                }
            } else if overdue_ms >= 60_000 {
                format!(
                    "{} (finished {} ago)",
                    rec.label,
                    format_duration_human(overdue_ms)
                )
            } else {
                rec.label.clone()
            };

            let effective_cfg = if rec.is_scheduled && !self.config.sound.scheduled_chime {
                let mut c = self.config.clone();
                c.sound.muted = true;
                Some(c)
            } else {
                None
            };
            let cfg_ref = effective_cfg.as_ref().unwrap_or(&self.config);

            let outcome = dispatch_alert(
                &AlertEvent {
                    alert_id: alert_id.clone(),
                    kind,
                    title,
                    body,
                    overdue_ms,
                },
                self.dnd,
                cfg_ref,
                &self.sounds_dir,
                has_ui_clients,
            );

            if let Some(pid) = outcome.audio_pid {
                self.active_audio_pids.push(pid as libc::pid_t);
            }
            if kind == AlertKind::Timer && !outcome.visual_only && !self.config.sound.muted {
                should_loop_kitchen_alarm = true;
            }

            self.pending_alerts.retain(|a| a.timer_id != rec.id);
            self.pending_alerts.push(PendingAlert {
                alert_id: alert_id.clone(),
                timer_id: rec.id.clone(),
                kind,
                label: rec.label.clone(),
                fired_at_ms,
                visual_only: outcome.visual_only,
                away: outcome.away_detected,
                phase: None,
                next_phase: None,
                prog_prompt: None,
                prog_elapsed_sec: None,
                prog_max_sec: None,
                prog_chunk_sec: None,
            });

            frames.push(
                ServerMessage::Fired {
                    alert_id,
                    timer_id: rec.id.clone(),
                    kind,
                    label: rec.label.clone(),
                    fired_at_ms,
                    overdue_ms,
                    visual_only: outcome.visual_only,
                    away: outcome.away_detected,
                    phase: None,
                    next_phase: None,
                    prog_prompt: None,
                    prog_elapsed_sec: None,
                    prog_max_sec: None,
                    prog_chunk_sec: None,
                }
                .to_ndjson_line(),
            );
        }

        if should_loop_kitchen_alarm {
            self.arm_alarm_loop(now_ms);
        }

        if let Some(pomo) = fired_pomo {
            total_fired += 1;
            let overdue_ms = (now_ms - pomo.fired_at_ms).max(0);
            let alert_id = Uuid::now_v7().to_string();
            let (title, label) = if pomo.mode == PomodoroMode::Progressive {
                match pomo.prog_prompt.as_deref() {
                    Some("cap_reached") => {
                        let mins = pomo.prog_elapsed_sec / 60;
                        (
                            format!("Focus cap reached ({mins}m)"),
                            format!("{mins}m focused — time for a break (or override +{}m)", pomo.prog_chunk_sec / 60),
                        )
                    }
                    Some("extend") => {
                        let mins = pomo.prog_elapsed_sec / 60;
                        let max_m = pomo.prog_max_sec / 60;
                        (
                            format!("{mins}m focus checkpoint"),
                            format!("Still in flow? Extend +{}m ({mins}/{max_m}m) or take a break", pomo.prog_chunk_sec / 60),
                        )
                    }
                    _ => (
                        format!("Pomodoro: {} complete", pomo.completed_phase.display_name()),
                        format!(
                            "{} complete (next: {})",
                            pomo.completed_phase.display_name(),
                            pomo.next_phase.display_name()
                        ),
                    ),
                }
            } else {
                let lbl = match &pomo.linked_task_title {
                    Some(t) => format!(
                        "{} complete — {} (next: {})",
                        pomo.completed_phase.display_name(),
                        t,
                        pomo.next_phase.display_name()
                    ),
                    None => format!(
                        "{} complete (next: {})",
                        pomo.completed_phase.display_name(),
                        pomo.next_phase.display_name()
                    ),
                };
                (
                    format!("Pomodoro: {} complete", pomo.completed_phase.display_name()),
                    lbl,
                )
            };

            let outcome = dispatch_alert(
                &AlertEvent {
                    alert_id: alert_id.clone(),
                    kind: AlertKind::Pomodoro,
                    title,
                    body: label.clone(),
                    overdue_ms,
                },
                self.dnd,
                &self.config,
                &self.sounds_dir,
                has_ui_clients,
            );
            if let Some(pid) = outcome.audio_pid {
                self.active_audio_pids.push(pid as libc::pid_t);
            }

            let prog_elapsed = if pomo.mode == PomodoroMode::Progressive {
                Some(pomo.prog_elapsed_sec)
            } else {
                None
            };
            let prog_max = if pomo.mode == PomodoroMode::Progressive {
                Some(pomo.prog_max_sec)
            } else {
                None
            };
            let prog_chunk = if pomo.mode == PomodoroMode::Progressive {
                Some(pomo.prog_chunk_sec)
            } else {
                None
            };

            self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
            self.pending_alerts.push(PendingAlert {
                alert_id: alert_id.clone(),
                timer_id: "pomodoro".to_string(),
                kind: AlertKind::Pomodoro,
                label: label.clone(),
                fired_at_ms: pomo.fired_at_ms,
                visual_only: outcome.visual_only,
                away: outcome.away_detected,
                phase: Some(pomo.completed_phase),
                next_phase: Some(pomo.next_phase),
                prog_prompt: pomo.prog_prompt.clone(),
                prog_elapsed_sec: prog_elapsed,
                prog_max_sec: prog_max,
                prog_chunk_sec: prog_chunk,
            });

            frames.push(
                ServerMessage::Fired {
                    alert_id,
                    timer_id: "pomodoro".to_string(),
                    kind: AlertKind::Pomodoro,
                    label,
                    fired_at_ms: pomo.fired_at_ms,
                    overdue_ms,
                    visual_only: outcome.visual_only,
                    away: outcome.away_detected,
                    phase: Some(pomo.completed_phase),
                    next_phase: Some(pomo.next_phase),
                    prog_prompt: pomo.prog_prompt,
                    prog_elapsed_sec: prog_elapsed,
                    prog_max_sec: prog_max,
                    prog_chunk_sec: prog_chunk,
                }
                .to_ndjson_line(),
            );
        }

        if total_fired > 0 {
            self.reconcile_blocker();
            let snap = self.build_snapshot(now_ms)?;
            frames.push(ServerMessage::from_snapshot(snap).to_ndjson_line());
            for frame in frames {
                self.broadcast_raw(frame.as_bytes());
            }
        }

        self.sync_timerfd()?;
        Ok(total_fired)
    }

    fn broadcast_snapshot(&mut self) -> Result<(), String> {
        let now_ms = now_epoch_ms();
        let snap = self.build_snapshot(now_ms)?;
        let line = ServerMessage::from_snapshot(snap).to_ndjson_line();
        self.broadcast_raw(line.as_bytes());
        Ok(())
    }

    fn broadcast_raw(&mut self, bytes: &[u8]) {
        let fds: Vec<RawFd> = self.clients.keys().copied().collect();
        for fd in fds {
            self.send_to_client(fd, bytes);
        }
    }

    fn send_to_client(&mut self, fd: RawFd, bytes: &[u8]) {
        let mut needs_epoll_update = None;
        let mut should_remove = false;

        if let Some(client) = self.clients.get_mut(&fd) {
            client.queue_bytes(bytes);
            if client.closed {
                should_remove = true;
            } else {
                let want = !client.write_buf.is_empty();
                if want != client.want_write {
                    client.want_write = want;
                    needs_epoll_update = Some(want);
                }
            }
        }

        if should_remove {
            self.remove_client(fd);
        } else if let Some(want_write) = needs_epoll_update {
            let _ = epoll_mod(self.epfd.raw(), fd, want_write);
        }
    }

    fn remove_client(&mut self, fd: RawFd) {
        if self.clients.remove(&fd).is_some() {
            unsafe {
                libc::epoll_ctl(self.epfd.raw(), libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut());
            }
        }
    }

    fn accept_new_client(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let fd = stream.as_raw_fd();
        if epoll_add(self.epfd.raw(), fd, libc::EPOLLIN as u32).is_err() {
            return;
        }
        self.clients.insert(fd, ClientConn::new(stream));

        let now_ms = now_epoch_ms();
        if let Ok(snap) = self.build_snapshot(now_ms) {
            let line = ServerMessage::from_snapshot(snap).to_ndjson_line();
            self.send_to_client(fd, line.as_bytes());
        }

        let alerts: Vec<String> = self
            .pending_alerts
            .iter()
            .map(|a| {
                let overdue_ms = (now_ms - a.fired_at_ms).max(0);
                ServerMessage::Fired {
                    alert_id: a.alert_id.clone(),
                    timer_id: a.timer_id.clone(),
                    kind: a.kind,
                    label: a.label.clone(),
                    fired_at_ms: a.fired_at_ms,
                    overdue_ms,
                    visual_only: a.visual_only,
                    away: a.away,
                    phase: a.phase,
                    next_phase: a.next_phase,
                    prog_prompt: a.prog_prompt.clone(),
                    prog_elapsed_sec: a.prog_elapsed_sec,
                    prog_max_sec: a.prog_max_sec,
                    prog_chunk_sec: a.prog_chunk_sec,
                }
                .to_ndjson_line()
            })
            .collect();

        for line in alerts {
            self.send_to_client(fd, line.as_bytes());
        }
    }

    fn handle_client_readable(&mut self, fd: RawFd) {
        let mut lines = Vec::new();
        let mut closed = false;

        if let Some(client) = self.clients.get_mut(&fd) {
            let mut buf = [0u8; 4096];
            loop {
                match client.stream.read(&mut buf) {
                    Ok(0) => {
                        closed = true;
                        break;
                    }
                    Ok(n) => {
                        client.read_buf.extend_from_slice(&buf[..n]);
                        if client.read_buf.len() > MAX_READ_LINE_BYTES {
                            closed = true;
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        closed = true;
                        break;
                    }
                }
            }

            while let Some(pos) = client.read_buf.iter().position(|&b| b == b'\n') {
                let mut line_bytes: Vec<u8> = client.read_buf.drain(..=pos).collect();
                if line_bytes.ends_with(b"\n") {
                    line_bytes.pop();
                }
                if line_bytes.ends_with(b"\r") {
                    line_bytes.pop();
                }
                if let Ok(s) = String::from_utf8(line_bytes) {
                    if !s.trim().is_empty() {
                        lines.push(s);
                    }
                }
            }
        }

        for line in lines {
            self.handle_request_line(fd, &line);
        }

        if closed {
            self.remove_client(fd);
        }
    }

    fn handle_client_writable(&mut self, fd: RawFd) {
        let mut should_remove = false;
        let mut clear_epollout = false;

        if let Some(client) = self.clients.get_mut(&fd) {
            client.flush_nonblocking();
            if client.closed {
                should_remove = true;
            } else if client.write_buf.is_empty() && client.want_write {
                client.want_write = false;
                clear_epollout = true;
            }
        }

        if should_remove {
            self.remove_client(fd);
        } else if clear_epollout {
            let _ = epoll_mod(self.epfd.raw(), fd, false);
        }
    }

    fn handle_request_line(&mut self, fd: RawFd, line: &str) {
        let req = match parse_client_request(line) {
            Ok(r) => r,
            Err((req_id, msg)) => {
                let resp = ServerMessage::err(req_id, msg).to_ndjson_line();
                self.send_to_client(fd, resp.as_bytes());
                return;
            }
        };

        let req_id = req.req_id;
        let now_ms = now_epoch_ms();
        let mut state_changed = false;
        let mut check_due = false;

        let response = match req.op {
            ClientOp::Ping => ServerMessage::ok(
                req_id,
                json!({ "pong": true, "server_time_ms": now_ms }),
            ),
            ClientOp::Snapshot => match self.build_snapshot(now_ms) {
                Ok(snap) => ServerMessage::ok(
                    req_id,
                    serde_json::to_value(snap).unwrap_or(json!({})),
                ),
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::Parse { text } => match parse_input(&text, now_ms) {
                Ok(res) => ServerMessage::ok(
                    req_id,
                    serde_json::to_value(res).unwrap_or(json!({})),
                ),
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::Quick { text } => match parse_input(&text, now_ms) {
                Ok(parsed) => match &parsed.intent {
                    ParsedIntent::Timer {
                        duration_ms,
                        target_at_ms,
                        label,
                    } => match self
                        .db
                        .add_timer(TimerKind::Timer, label, *duration_ms, *target_at_ms, now_ms)
                    {
                        Ok(rec) => {
                            state_changed = true;
                            check_due = true;
                            let snap = TimerSnapshot::from_record(&rec, now_ms);
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "timer": snap,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::Reminder {
                        duration_ms,
                        target_at_ms,
                        label,
                    } => match self.db.add_timer(
                        TimerKind::Reminder,
                        label,
                        *duration_ms,
                        *target_at_ms,
                        now_ms,
                    ) {
                        Ok(rec) => {
                            state_changed = true;
                            check_due = true;
                            let snap = TimerSnapshot::from_record(&rec, now_ms);
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "timer": snap,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::Pomodoro {
                        focus_min,
                        break_min,
                        ..
                    } => {
                        let start_res = match (focus_min, break_min) {
                            (Some(f), Some(b)) => self
                                .db
                                .find_or_create_cadence_profile(*f, *b, now_ms)
                                .and_then(|prof| {
                                    self.db.pomo_start(Some(&prof.name), None, now_ms)
                                }),
                            _ => self.db.pomo_start(None, None, now_ms),
                        };
                        match start_res
                            .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
                        {
                            Ok(pomo_snap) => {
                                self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                                state_changed = true;
                                check_due = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "pomodoro": pomo_snap,
                                        "intent": parsed.intent,
                                        "preview": parsed.preview,
                                    }),
                                )
                            }
                            Err(e) => ServerMessage::err(req_id, e),
                        }
                    }
                    ParsedIntent::ScheduledReminder {
                        duration_ms,
                        target_at_ms,
                        label,
                    } => match self.db.add_timer_with_flags(
                        TimerKind::Reminder,
                        label,
                        *duration_ms,
                        *target_at_ms,
                        true,
                        None,
                        now_ms,
                    ) {
                        Ok(rec) => {
                            state_changed = true;
                            check_due = true;
                            let snap = TimerSnapshot::from_record(&rec, now_ms);
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "timer": snap,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::Task {
                        title,
                        list_slug,
                        priority,
                        due_at_ms,
                        due_has_time,
                    } => match self.db.add_task(
                        NewTaskInput {
                            list_id_or_slug: list_slug.clone(),
                            parent_id: None,
                            title: title.clone(),
                            notes: String::new(),
                            priority: *priority as i64,
                            due_at_ms: *due_at_ms,
                            due_has_time: *due_has_time,
                            estimated_pomos: 0,
                        },
                        now_ms,
                    ) {
                        Ok(task) => {
                            state_changed = true;
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "task": task,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::Recurrence {
                        rule,
                        next_fire_at_ms,
                        label,
                    } => match self.db.add_recurrence(label, rule, *next_fire_at_ms, now_ms) {
                        Ok(rec) => {
                            state_changed = true;
                            check_due = true;
                            let snap = RecurrenceSnapshot::from_record(&rec);
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "recurrence": snap,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::CalendarSync { path } => {
                        match self.sync_calendar(path.as_deref(), now_ms) {
                            Ok((added, skipped)) => {
                                if added > 0 {
                                    state_changed = true;
                                    check_due = true;
                                }
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "added": added,
                                        "skipped": skipped,
                                        "intent": parsed.intent,
                                        "preview": format!("Imported {added} event(s) ({skipped} skipped)"),
                                    }),
                                )
                            }
                            Err(e) => ServerMessage::err(req_id, e),
                        }
                    }
                    ParsedIntent::Focus { enabled } => {
                        self.focus_mode = enabled.unwrap_or(!self.focus_mode);
                        self.reconcile_blocker();
                        state_changed = true;
                        let blocker = self.build_blocker_snapshot().ok();
                        ServerMessage::ok(
                            req_id,
                            json!({
                                "focus_mode": self.focus_mode,
                                "blocker": blocker,
                                "intent": parsed.intent,
                                "preview": if self.focus_mode { "Focus Mode ON" } else { "Focus Mode OFF" },
                            }),
                        )
                    }
                    ParsedIntent::BlockSites { domains } => {
                        match self.db.add_blocked_sites(domains, now_ms) {
                            Ok(added) => {
                                self.reconcile_blocker();
                                state_changed = true;
                                let blocker = self.build_blocker_snapshot().ok();
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "added": added,
                                        "blocker": blocker,
                                        "intent": parsed.intent,
                                        "preview": parsed.preview,
                                    }),
                                )
                            }
                            Err(e) => ServerMessage::err(req_id, e),
                        }
                    }
                    ParsedIntent::UnblockSites { domains } => {
                        match self.db.remove_blocked_sites(domains) {
                            Ok(removed) => {
                                self.reconcile_blocker();
                                state_changed = true;
                                let blocker = self.build_blocker_snapshot().ok();
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "removed": removed,
                                        "blocker": blocker,
                                        "intent": parsed.intent,
                                        "preview": parsed.preview,
                                    }),
                                )
                            }
                            Err(e) => ServerMessage::err(req_id, e),
                        }
                    }
                    ParsedIntent::Countdown {
                        target_at_ms,
                        has_time,
                        label,
                    } => match self.db.add_countdown(label, *target_at_ms, *has_time, now_ms) {
                        Ok(rec) => {
                            state_changed = true;
                            let now_dt = SystemLocalTz.from_epoch_ms(now_ms);
                            let (today_start_ms, _) = local_day_bounds_ms(now_ms);
                            let (rec_day_start, _) = local_day_bounds_ms(rec.target_at_ms);
                            let snap = CountdownSnapshot {
                                id: rec.id,
                                source: CountdownSource::Custom,
                                label: rec.label,
                                target_at_ms: rec.target_at_ms,
                                has_time: rec.has_time,
                                date_label: format_countdown_date_label(
                                    rec.target_at_ms,
                                    rec.has_time,
                                    now_dt.year,
                                ),
                                is_today: rec_day_start == today_start_ms,
                            };
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "countdown": snap,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    },
                    ParsedIntent::ManageReminders { action, query } => match action {
                        ManageAction::List => {
                            let recs = self.db.list_recurrences(true).unwrap_or_default();
                            let timers = self.db.list_active_timers().unwrap_or_default();
                            let q_lower = query.as_deref().map(|s| s.to_ascii_lowercase());
                            let filtered_recs: Vec<RecurrenceSnapshot> = recs
                                .iter()
                                .filter(|r| {
                                    q_lower
                                        .as_ref()
                                        .map(|q| r.label.to_ascii_lowercase().contains(q))
                                        .unwrap_or(true)
                                })
                                .map(RecurrenceSnapshot::from_record)
                                .collect();
                            let filtered_timers: Vec<TimerSnapshot> = timers
                                .iter()
                                .filter(|t| {
                                    q_lower
                                        .as_ref()
                                        .map(|q| t.label.to_ascii_lowercase().contains(q))
                                        .unwrap_or(true)
                                })
                                .map(|t| TimerSnapshot::from_record(t, now_ms))
                                .collect();
                            ServerMessage::ok(
                                req_id,
                                json!({
                                    "recurrences": filtered_recs,
                                    "timers": filtered_timers,
                                    "intent": parsed.intent,
                                    "preview": parsed.preview,
                                }),
                            )
                        }
                        ManageAction::Remove => {
                            let q = query.as_deref().unwrap_or("");
                            if let Ok(rec) = self.db.delete_recurrence(q, now_ms) {
                                state_changed = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "deleted_recurrence": RecurrenceSnapshot::from_record(&rec),
                                        "intent": parsed.intent,
                                        "preview": format!("Removed recurrence '{}'", rec.label),
                                    }),
                                )
                            } else if let Ok(timer_id) = self.db.delete_timer(q, now_ms) {
                                self.pending_alerts.retain(|a| a.timer_id != timer_id);
                                state_changed = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "deleted_timer_id": timer_id,
                                        "intent": parsed.intent,
                                        "preview": format!("Removed timer '{q}'"),
                                    }),
                                )
                            } else if let Ok(cd) = self.db.delete_countdown(q, now_ms) {
                                state_changed = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "deleted_countdown_id": cd.id,
                                        "intent": parsed.intent,
                                        "preview": format!("Removed countdown '{}'", cd.label),
                                    }),
                                )
                            } else {
                                ServerMessage::err(req_id, format!("no reminder, recurrence, or countdown matching '{q}'"))
                            }
                        }
                        ManageAction::Pause => {
                            let q = query.as_deref().unwrap_or("");
                            if let Ok(rec) = self.db.set_recurrence_enabled(q, false, None, now_ms) {
                                state_changed = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "recurrence": RecurrenceSnapshot::from_record(&rec),
                                        "intent": parsed.intent,
                                        "preview": format!("Paused '{}'", rec.label),
                                    }),
                                )
                            } else if let Ok(timer) = self.db.pause_timer(q, now_ms) {
                                state_changed = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "timer": TimerSnapshot::from_record(&timer, now_ms),
                                        "intent": parsed.intent,
                                        "preview": format!("Paused '{}'", timer.label),
                                    }),
                                )
                            } else {
                                ServerMessage::err(req_id, format!("no reminder or recurrence matching '{q}'"))
                            }
                        }
                        ManageAction::Resume => {
                            let q = query.as_deref().unwrap_or("");
                            if let Ok(existing) = self.db.resolve_recurrence(q) {
                                let next_ms = existing
                                    .rule
                                    .next_occurrence_ms(now_ms, &SystemLocalTz)
                                    .ok();
                                match self.db.set_recurrence_enabled(&existing.id, true, next_ms, now_ms) {
                                    Ok(rec) => {
                                        state_changed = true;
                                        check_due = true;
                                        ServerMessage::ok(
                                            req_id,
                                            json!({
                                                "recurrence": RecurrenceSnapshot::from_record(&rec),
                                                "intent": parsed.intent,
                                                "preview": format!("Resumed '{}'", rec.label),
                                            }),
                                        )
                                    }
                                    Err(e) => ServerMessage::err(req_id, e),
                                }
                            } else if let Ok(timer) = self.db.resume_timer(q, now_ms) {
                                state_changed = true;
                                check_due = true;
                                ServerMessage::ok(
                                    req_id,
                                    json!({
                                        "timer": TimerSnapshot::from_record(&timer, now_ms),
                                        "intent": parsed.intent,
                                        "preview": format!("Resumed '{}'", timer.label),
                                    }),
                                )
                            } else {
                                ServerMessage::err(req_id, format!("no reminder or recurrence matching '{q}'"))
                            }
                        }
                    },
                },
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TimerAdd {
                kind,
                duration_ms,
                target_at_ms,
                label,
            } => {
                let resolved = match (duration_ms, target_at_ms) {
                    (Some(d), Some(t)) => Ok((d, t)),
                    (Some(d), None) if d > 0 => Ok((d, now_ms + d)),
                    (Some(_), None) => Err("duration_ms must be positive".to_string()),
                    (None, Some(t)) => Ok(((t - now_ms).max(0), t)),
                    (None, None) => {
                        Err("timer.add requires either duration_ms or target_at_ms".to_string())
                    }
                };
                match resolved.and_then(|(dur, tgt)| {
                    self.db.add_timer(kind, &label, dur, tgt, now_ms)
                }) {
                    Ok(rec) => {
                        state_changed = true;
                        check_due = true;
                        let snap = TimerSnapshot::from_record(&rec, now_ms);
                        ServerMessage::ok(req_id, json!({ "timer": snap }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::TimerPause { id } => match self.db.pause_timer(&id, now_ms) {
                Ok(rec) => {
                    state_changed = true;
                    let snap = TimerSnapshot::from_record(&rec, now_ms);
                    ServerMessage::ok(req_id, json!({ "timer": snap }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TimerResume { id } => match self.db.resume_timer(&id, now_ms) {
                Ok(rec) => {
                    state_changed = true;
                    check_due = true;
                    let snap = TimerSnapshot::from_record(&rec, now_ms);
                    ServerMessage::ok(req_id, json!({ "timer": snap }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TimerAdjust { id, delta_ms } => {
                match self.db.adjust_timer(&id, delta_ms, now_ms) {
                    Ok(rec) => {
                        state_changed = true;
                        check_due = true;
                        let snap = TimerSnapshot::from_record(&rec, now_ms);
                        ServerMessage::ok(req_id, json!({ "timer": snap }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::TimerReset { id } => match self.db.reset_timer(&id, now_ms) {
                Ok(rec) => {
                    self.pending_alerts.retain(|a| a.timer_id != rec.id);
                    self.stop_alarm_if_no_fired_timers();
                    state_changed = true;
                    let snap = TimerSnapshot::from_record(&rec, now_ms);
                    ServerMessage::ok(req_id, json!({ "timer": snap }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TimerSnooze { id, duration_ms } => {
                match self.db.snooze_timer(&id, duration_ms, now_ms) {
                    Ok(rec) => {
                        self.pending_alerts.retain(|a| a.timer_id != rec.id);
                        self.stop_alarm_if_no_fired_timers();
                        state_changed = true;
                        check_due = true;
                        let snap = TimerSnapshot::from_record(&rec, now_ms);
                        ServerMessage::ok(req_id, json!({ "timer": snap }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::TimerDismiss { id } => match self.db.dismiss_timer(&id, now_ms) {
                Ok(rec) => {
                    self.pending_alerts.retain(|a| a.timer_id != rec.id);
                    self.stop_alarm_if_no_fired_timers();
                    state_changed = true;
                    let snap = TimerSnapshot::from_record(&rec, now_ms);
                    ServerMessage::ok(req_id, json!({ "timer": snap }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TimerDelete { id } => match self.db.delete_timer(&id, now_ms) {
                Ok(deleted_id) => {
                    self.pending_alerts.retain(|a| a.timer_id != deleted_id);
                    self.stop_alarm_if_no_fired_timers();
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "deleted": true, "id": deleted_id }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            // ---- Pomodoro ----
            ClientOp::PomoStart {
                profile,
                task_id,
                focus_min,
                break_min,
            } => {
                let resolved_profile = if let (Some(f), Some(b)) = (focus_min, break_min) {
                    self.db
                        .find_or_create_cadence_profile(f, b, now_ms)
                        .map(|p| Some(p.name))
                } else {
                    Ok(profile)
                };
                match resolved_profile
                    .and_then(|p| self.db.pomo_start(p.as_deref(), task_id.as_deref(), now_ms))
                    .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
                {
                    Ok(pomo) => {
                        self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                        state_changed = true;
                        check_due = true;
                        ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::PomoPause => match self
                .db
                .pomo_pause(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoResume => match self
                .db
                .pomo_resume(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    state_changed = true;
                    check_due = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoSkip => match self
                .db
                .pomo_skip(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                    state_changed = true;
                    check_due = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoStop => match self
                .db
                .pomo_stop(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoExtend => match self
                .db
                .pomo_extend(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                    state_changed = true;
                    check_due = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoTakeBreak => match self
                .db
                .pomo_take_break(now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    self.pending_alerts.retain(|a| a.timer_id != "pomodoro");
                    state_changed = true;
                    check_due = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoConfigure {
                mode,
                focus_sec,
                short_break_sec,
                long_break_sec,
                prog_chunk_sec,
                prog_max_sec,
            } => match self
                .db
                .pomo_configure(
                    PomodoroConfigPatch {
                        mode,
                        focus_sec,
                        short_break_sec,
                        long_break_sec,
                        prog_chunk_sec,
                        prog_max_sec,
                    },
                    now_ms,
                )
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoProfileSet { profile } => match self
                .db
                .pomo_set_profile(&profile, now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoProfileUpsert {
                name,
                focus_sec,
                short_break_sec,
                long_break_sec,
                cycles_before_long,
                auto_start_focus,
                auto_start_break,
            } => match self.db.upsert_pomodoro_profile(
                &name,
                focus_sec,
                short_break_sec,
                long_break_sec,
                cycles_before_long,
                auto_start_focus,
                auto_start_break,
                now_ms,
            ) {
                Ok(prof) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "profile": prof }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::PomoLinkTask { task_id } => match self
                .db
                .pomo_link_task(task_id.as_deref(), now_ms)
                .and_then(|(st, prof)| self.build_pomo_snapshot(&st, &prof, now_ms))
            {
                Ok(pomo) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "pomodoro": pomo }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            // ---- Todo Lists & Tasks ----
            ClientOp::ListAdd { name, slug } => {
                match self.db.add_todo_list(&name, slug.as_deref(), now_ms) {
                    Ok(list) => {
                        state_changed = true;
                        ServerMessage::ok(req_id, json!({ "list": list }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::ListRename { id, name } => match self.db.rename_todo_list(&id, &name, now_ms) {
                Ok(list) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "list": list }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::ListDelete { id } => match self.db.delete_todo_list(&id, now_ms) {
                Ok(deleted_id) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "deleted": true, "id": deleted_id }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TaskAdd {
                title,
                list_id,
                parent_id,
                notes,
                priority,
                due_at_ms,
                due_has_time,
                estimated_pomos,
            } => match self.db.add_task(
                NewTaskInput {
                    list_id_or_slug: list_id,
                    parent_id,
                    title,
                    notes,
                    priority,
                    due_at_ms,
                    due_has_time,
                    estimated_pomos,
                },
                now_ms,
            ) {
                Ok(task) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "task": task }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TaskUpdate {
                id,
                title,
                notes,
                priority,
                due_at_ms,
                due_has_time,
                estimated_pomos,
                sort_order,
                list_id,
                archived,
            } => match self.db.update_task(
                &id,
                TaskPatch {
                    title,
                    notes,
                    priority,
                    due_at_ms,
                    due_has_time,
                    estimated_pomos,
                    sort_order,
                    list_id_or_slug: list_id,
                    archived,
                },
                now_ms,
            ) {
                Ok(task) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "task": task }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::TaskToggle { id, completed } => {
                match self.db.toggle_task(&id, completed, now_ms) {
                    Ok(task) => {
                        state_changed = true;
                        ServerMessage::ok(req_id, json!({ "task": task }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::TaskDelete { id } => match self.db.delete_task(&id, now_ms) {
                Ok(deleted_id) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "deleted": true, "id": deleted_id }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            // ---- DND / Sound / Alerts ----
            ClientOp::ClientSetDnd { dnd } => {
                if self.dnd != dnd {
                    self.dnd = dnd;
                    state_changed = true;
                }
                ServerMessage::ok(req_id, json!({ "dnd": self.dnd }))
            }
            ClientOp::SoundSet { muted, volume } => {
                if let Some(m) = muted {
                    self.config.sound.muted = m;
                    if m {
                        self.stop_alarm_loop();
                    }
                    state_changed = true;
                }
                if let Some(v) = volume {
                    self.config.sound.volume = v.clamp(0.0, 1.5);
                    state_changed = true;
                }
                ServerMessage::ok(
                    req_id,
                    json!({
                        "muted": self.config.sound.muted,
                        "volume": self.config.sound.volume
                    }),
                )
            }
            ClientOp::AlertAck { alert_id } => {
                let before = self.pending_alerts.len();
                self.pending_alerts.retain(|a| a.alert_id != alert_id);
                let acked = self.pending_alerts.len() < before;
                ServerMessage::ok(req_id, json!({ "alert_id": alert_id, "acked": acked }))
            }
            ClientOp::AlertTest { kind, label } => {
                let alert_id = Uuid::now_v7().to_string();
                let outcome = dispatch_alert(
                    &AlertEvent {
                        alert_id: alert_id.clone(),
                        kind,
                        title: format!("Tether test ({})", kind.as_str()),
                        body: label,
                        overdue_ms: 0,
                    },
                    self.dnd,
                    &self.config,
                    &self.sounds_dir,
                    false,
                );
                ServerMessage::ok(
                    req_id,
                    json!({
                        "alert_id": alert_id,
                        "visual_only": outcome.visual_only,
                        "sound_played": outcome.sound_played,
                        "notification_sent": outcome.notification_sent,
                        "away_detected": outcome.away_detected,
                        "away_hook_triggered": outcome.away_hook_triggered
                    }),
                )
            }
            ClientOp::RecurrenceList => match self.db.list_recurrences(true) {
                Ok(recs) => {
                    let snaps: Vec<RecurrenceSnapshot> =
                        recs.iter().map(RecurrenceSnapshot::from_record).collect();
                    ServerMessage::ok(req_id, json!({ "recurrences": snaps }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::RecurrencePause { id } => {
                match self.db.set_recurrence_enabled(&id, false, None, now_ms) {
                    Ok(rec) => {
                        state_changed = true;
                        ServerMessage::ok(
                            req_id,
                            json!({ "recurrence": RecurrenceSnapshot::from_record(&rec) }),
                        )
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::RecurrenceResume { id } => match self.db.resolve_recurrence(&id) {
                Ok(existing) => {
                    let next_ms = existing
                        .rule
                        .next_occurrence_ms(now_ms, &SystemLocalTz)
                        .ok();
                    match self
                        .db
                        .set_recurrence_enabled(&existing.id, true, next_ms, now_ms)
                    {
                        Ok(rec) => {
                            state_changed = true;
                            check_due = true;
                            ServerMessage::ok(
                                req_id,
                                json!({ "recurrence": RecurrenceSnapshot::from_record(&rec) }),
                            )
                        }
                        Err(e) => ServerMessage::err(req_id, e),
                    }
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::RecurrenceDelete { id } => match self.db.delete_recurrence(&id, now_ms) {
                Ok(rec) => {
                    state_changed = true;
                    ServerMessage::ok(
                        req_id,
                        json!({ "recurrence": RecurrenceSnapshot::from_record(&rec) }),
                    )
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::CalendarSync { path } => match self.sync_calendar(path.as_deref(), now_ms) {
                Ok((added, skipped)) => {
                    if added > 0 {
                        state_changed = true;
                        check_due = true;
                    }
                    ServerMessage::ok(req_id, json!({ "added": added, "skipped": skipped }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            // ---- Focus Mode & Website Blocker ----
            ClientOp::FocusSet { enabled } => {
                if self.focus_mode != enabled {
                    self.focus_mode = enabled;
                    state_changed = true;
                }
                self.reconcile_blocker();
                let blocker = self.build_blocker_snapshot().ok();
                ServerMessage::ok(
                    req_id,
                    json!({
                        "focus_mode": self.focus_mode,
                        "blocker": blocker
                    }),
                )
            }
            ClientOp::FocusToggle => {
                self.focus_mode = !self.focus_mode;
                state_changed = true;
                self.reconcile_blocker();
                let blocker = self.build_blocker_snapshot().ok();
                ServerMessage::ok(
                    req_id,
                    json!({
                        "focus_mode": self.focus_mode,
                        "blocker": blocker
                    }),
                )
            }
            ClientOp::BlockerAdd { domains } => match self.db.add_blocked_sites(&domains, now_ms) {
                Ok(added) => {
                    self.reconcile_blocker();
                    state_changed = true;
                    let blocker = self.build_blocker_snapshot().ok();
                    ServerMessage::ok(req_id, json!({ "added": added, "blocker": blocker }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::BlockerRemove { domains } => match self.db.remove_blocked_sites(&domains) {
                Ok(removed) => {
                    self.reconcile_blocker();
                    state_changed = true;
                    let blocker = self.build_blocker_snapshot().ok();
                    ServerMessage::ok(req_id, json!({ "removed": removed, "blocker": blocker }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::BlockerToggle { domain, enabled } => {
                match self.db.set_blocked_site_enabled(&domain, enabled) {
                    Ok(site) => {
                        self.reconcile_blocker();
                        state_changed = true;
                        let blocker = self.build_blocker_snapshot().ok();
                        ServerMessage::ok(req_id, json!({ "site": site, "blocker": blocker }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::BlockerStatus => {
                self.blocker.refresh_status();
                self.reconcile_blocker();
                state_changed = true;
                match self.build_blocker_snapshot() {
                    Ok(blocker) => ServerMessage::ok(req_id, json!({ "blocker": blocker })),
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            // ---- Silent Countdowns ----
            ClientOp::CountdownAdd {
                label,
                target_at_ms,
                has_time,
            } => match self.db.add_countdown(&label, target_at_ms, has_time, now_ms) {
                Ok(rec) => {
                    state_changed = true;
                    let now_dt = SystemLocalTz.from_epoch_ms(now_ms);
                    let (today_start_ms, _) = local_day_bounds_ms(now_ms);
                    let (rec_day_start, _) = local_day_bounds_ms(rec.target_at_ms);
                    let snap = CountdownSnapshot {
                        id: rec.id,
                        source: CountdownSource::Custom,
                        label: rec.label,
                        target_at_ms: rec.target_at_ms,
                        has_time: rec.has_time,
                        date_label: format_countdown_date_label(
                            rec.target_at_ms,
                            rec.has_time,
                            now_dt.year,
                        ),
                        is_today: rec_day_start == today_start_ms,
                    };
                    ServerMessage::ok(req_id, json!({ "countdown": snap }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::CountdownDelete { id } => match self.db.delete_countdown(&id, now_ms) {
                Ok(rec) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "deleted": true, "id": rec.id }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::CountdownHide { id } => {
                match self.db.hide_calendar_countdown(&id, now_ms) {
                    Ok(()) => {
                        state_changed = true;
                        ServerMessage::ok(req_id, json!({ "hidden": true, "id": id }))
                    }
                    Err(e) => ServerMessage::err(req_id, e),
                }
            }
            ClientOp::CountdownUnhideAll => match self.db.unhide_all_calendar_countdowns() {
                Ok(restored) => {
                    state_changed = true;
                    ServerMessage::ok(req_id, json!({ "restored": restored }))
                }
                Err(e) => ServerMessage::err(req_id, e),
            },
            ClientOp::CountdownList => match self.build_countdowns_snapshot(now_ms) {
                Ok((countdowns, hidden_calendar_countdowns)) => ServerMessage::ok(
                    req_id,
                    json!({
                        "server_time_ms": now_ms,
                        "countdowns": countdowns,
                        "hidden_calendar_countdowns": hidden_calendar_countdowns,
                    }),
                ),
                Err(e) => ServerMessage::err(req_id, e),
            },
        };

        if state_changed {
            self.reconcile_blocker();
        }

        let resp_line = response.to_ndjson_line();
        self.send_to_client(fd, resp_line.as_bytes());

        if check_due {
            let fired_count = self.process_due_work().unwrap_or(0);
            if fired_count == 0 && state_changed {
                let _ = self.broadcast_snapshot();
            }
        } else if state_changed {
            let _ = self.sync_timerfd();
            let _ = self.broadcast_snapshot();
        }
    }
}

fn prepare_socket(socket_path: &Path) -> Result<UnixListener, String> {
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create socket dir {}: {e}", parent.display()))?;
    }

    if fs::symlink_metadata(socket_path).is_ok() {
        match UnixStream::connect(socket_path) {
            Ok(_) => {
                return Err(format!(
                    "another tether daemon is already listening on {}",
                    socket_path.display()
                ));
            }
            Err(_) => {
                fs::remove_file(socket_path).map_err(|e| {
                    format!(
                        "failed to remove stale socket {}: {e}",
                        socket_path.display()
                    )
                })?;
            }
        }
    }

    let listener = UnixListener::bind(socket_path)
        .map_err(|e| format!("failed to bind socket {}: {e}", socket_path.display()))?;
    let _ = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600));
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("failed to set socket nonblocking: {e}"))?;
    Ok(listener)
}

fn setup_signalfd() -> Result<OwnedFd, String> {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        let mut mask = MaybeUninit::<libc::sigset_t>::zeroed().assume_init();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGINT);
        libc::sigaddset(&mut mask, libc::SIGTERM);
        libc::sigaddset(&mut mask, libc::SIGCHLD);
        if libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0 {
            return Err(format!(
                "sigprocmask failed: {}",
                io::Error::last_os_error()
            ));
        }
        let sfd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if sfd < 0 {
            return Err(format!("signalfd failed: {}", io::Error::last_os_error()));
        }
        Ok(OwnedFd(sfd))
    }
}

fn reap_children_nonblocking() {
    loop {
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if pid <= 0 {
            break;
        }
    }
}

fn epoll_add(epfd: RawFd, fd: RawFd, events: u32) -> Result<(), String> {
    let mut ev = libc::epoll_event {
        events,
        u64: fd as u64,
    };
    let rc = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut ev) };
    if rc != 0 {
        return Err(format!(
            "epoll_ctl ADD fd {fd} failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn epoll_mod(epfd: RawFd, fd: RawFd, want_write: bool) -> Result<(), String> {
    let mut events = libc::EPOLLIN as u32;
    if want_write {
        events |= libc::EPOLLOUT as u32;
    }
    let mut ev = libc::epoll_event {
        events,
        u64: fd as u64,
    };
    let rc = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_MOD, fd, &mut ev) };
    if rc != 0 {
        return Err(format!(
            "epoll_ctl MOD fd {fd} failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

pub fn run_daemon(paths: &AppPaths) -> Result<(), String> {
    let config = Config::load_or_create(&paths.config_path)?;
    let db = Database::open(&paths.db_path)?;
    let sounds_dir = paths.sounds_dir();
    ensure_builtin_sounds(&sounds_dir);

    let listener = prepare_socket(&paths.socket_path)?;
    let _socket_cleanup = SocketCleanup(paths.socket_path.clone());

    let epfd = {
        let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if fd < 0 {
            return Err(format!(
                "epoll_create1 failed: {}",
                io::Error::last_os_error()
            ));
        }
        OwnedFd(fd)
    };

    let timerfd = {
        let fd = unsafe {
            libc::timerfd_create(
                libc::CLOCK_REALTIME,
                libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!(
                "timerfd_create failed: {}",
                io::Error::last_os_error()
            ));
        }
        OwnedFd(fd)
    };

    let alarm_timerfd = {
        let fd = unsafe {
            libc::timerfd_create(
                libc::CLOCK_MONOTONIC,
                libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!(
                "timerfd_create(alarm) failed: {}",
                io::Error::last_os_error()
            ));
        }
        OwnedFd(fd)
    };

    let midnight_timerfd = {
        let fd = unsafe {
            libc::timerfd_create(
                libc::CLOCK_REALTIME,
                libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!(
                "timerfd_create(midnight) failed: {}",
                io::Error::last_os_error()
            ));
        }
        OwnedFd(fd)
    };

    let calendar_events_path = expand_tilde_path(&config.calendar.events_json_path);
    let calendar_inotify_fd = calendar_events_path.as_ref().and_then(|p| {
        let watch_dir = p.parent()?;
        if !watch_dir.exists() {
            return None;
        }
        let ifd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if ifd < 0 {
            return None;
        }
        let c_path = CString::new(watch_dir.as_os_str().as_bytes()).ok()?;
        let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_DELETE;
        let wd = unsafe { libc::inotify_add_watch(ifd, c_path.as_ptr(), mask) };
        if wd < 0 {
            unsafe { libc::close(ifd) };
            return None;
        }
        Some(OwnedFd(ifd))
    });

    let sigfd = setup_signalfd()?;

    let listener_fd = listener.as_raw_fd();
    let timer_raw = timerfd.raw();
    let alarm_raw = alarm_timerfd.raw();
    let midnight_raw = midnight_timerfd.raw();
    let inotify_raw = calendar_inotify_fd.as_ref().map(|f| f.raw());
    let sig_raw = sigfd.raw();

    epoll_add(epfd.raw(), listener_fd, libc::EPOLLIN as u32)?;
    epoll_add(epfd.raw(), timer_raw, libc::EPOLLIN as u32)?;
    epoll_add(epfd.raw(), alarm_raw, libc::EPOLLIN as u32)?;
    epoll_add(epfd.raw(), midnight_raw, libc::EPOLLIN as u32)?;
    if let Some(ifd) = inotify_raw {
        let _ = epoll_add(epfd.raw(), ifd, libc::EPOLLIN as u32);
    }
    epoll_add(epfd.raw(), sig_raw, libc::EPOLLIN as u32)?;

    let mut state = DaemonState {
        db,
        config,
        sounds_dir,
        dnd: false,
        focus_mode: false,
        blocker: HostsBlocker::new(),
        epfd,
        timerfd,
        alarm_timerfd,
        midnight_timerfd,
        calendar_inotify_fd,
        calendar_events_path,
        alarm_until_ms: None,
        active_audio_pids: Vec::new(),
        clients: HashMap::new(),
        pending_alerts: Vec::new(),
    };

    // Startup recovery: transition any overdue timers or Pomodoro phase, reconcile /etc/hosts blocker, and arm timerfd.
    state.process_due_work()?;
    state.reconcile_blocker();
    {
        let now_ms = now_epoch_ms();
        if let Ok((cds, _)) = state.build_countdowns_snapshot(now_ms) {
            state.sync_midnight_timerfd(now_ms, !cds.is_empty());
        }
    }

    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];

    loop {
        let n = unsafe {
            libc::epoll_wait(
                state.epfd.raw(),
                events.as_mut_ptr(),
                events.len() as i32,
                -1, // Infinite wait: zero wakeups when idle
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("epoll_wait failed: {err}"));
        }

        for ev in &events[..(n as usize)] {
            let fd = ev.u64 as RawFd;
            let mask = ev.events;

            if fd == sig_raw {
                let mut should_exit = false;
                loop {
                    let mut info = MaybeUninit::<libc::signalfd_siginfo>::zeroed();
                    let rc = unsafe {
                        libc::read(
                            sig_raw,
                            info.as_mut_ptr().cast::<libc::c_void>(),
                            std::mem::size_of::<libc::signalfd_siginfo>(),
                        )
                    };
                    if rc <= 0 {
                        break;
                    }
                    let info = unsafe { info.assume_init() };
                    match info.ssi_signo as i32 {
                        libc::SIGCHLD => reap_children_nonblocking(),
                        libc::SIGINT | libc::SIGTERM => should_exit = true,
                        _ => {}
                    }
                }
                if should_exit {
                    state.blocker.clear_on_shutdown();
                    state.stop_alarm_loop();
                    reap_children_nonblocking();
                    return Ok(());
                }
            } else if fd == alarm_raw {
                state.handle_alarm_tick();
            } else if fd == midnight_raw {
                DaemonState::drain_fd_u64(midnight_raw);
                let _ = state.broadcast_snapshot();
            } else if Some(fd) == inotify_raw {
                state.drain_inotify();
                let _ = state.broadcast_snapshot();
            } else if fd == timer_raw {
                state.drain_timerfd();
                if let Err(e) = state.process_due_work() {
                    eprintln!("tether daemon scheduler error: {e}");
                }
            } else if fd == listener_fd {
                loop {
                    match listener.accept() {
                        Ok((stream, _addr)) => {
                            state.accept_new_client(stream);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            eprintln!("tether daemon accept error: {e}");
                            break;
                        }
                    }
                }
            } else {
                if (mask & (libc::EPOLLERR as u32 | libc::EPOLLHUP as u32)) != 0
                    && (mask & libc::EPOLLIN as u32) == 0
                {
                    state.remove_client(fd);
                    continue;
                }
                if (mask & libc::EPOLLIN as u32) != 0 {
                    state.handle_client_readable(fd);
                }
                if (mask & libc::EPOLLOUT as u32) != 0 {
                    state.handle_client_writable(fd);
                }
            }
        }
    }
}
