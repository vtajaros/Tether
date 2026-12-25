use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::alerts::AlertKind;
use crate::blocker::BlockerSnapshot;
use crate::config::{AutoOpen, Config, DndConfig};
use crate::db::{
    PomodoroMode, PomodoroPhase, PomodoroProfile, PomodoroStateRecord, PomodoroStatus,
    PomodoroTodayStats, RecurrenceRecord, TaskRecord, TimerKind, TimerRecord, TimerState,
    TodoListRecord,
};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerSnapshot {
    pub id: String,
    pub kind: TimerKind,
    pub label: String,
    pub state: TimerState,
    pub duration_ms: i64,
    pub remaining_ms: i64,
    pub target_at_ms: Option<i64>,
    pub fired_at_ms: Option<i64>,
    pub overdue_ms: i64,
    pub snooze_count: i64,
    pub is_scheduled: bool,
    pub source_recurrence_id: Option<String>,
}

impl TimerSnapshot {
    pub fn from_record(rec: &TimerRecord, now_ms: i64) -> Self {
        let (remaining_ms, overdue_ms) = rec.live_remaining_and_overdue(now_ms);
        Self {
            id: rec.id.clone(),
            kind: rec.kind,
            label: rec.label.clone(),
            state: rec.state,
            duration_ms: rec.duration_ms,
            remaining_ms,
            target_at_ms: rec.target_at_ms,
            fired_at_ms: rec.fired_at_ms,
            overdue_ms,
            snooze_count: rec.snooze_count,
            is_scheduled: rec.is_scheduled,
            source_recurrence_id: rec.source_recurrence_id.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountdownSource {
    Calendar,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountdownSnapshot {
    pub id: String,
    pub source: CountdownSource,
    pub label: String,
    pub target_at_ms: i64,
    pub has_time: bool,
    pub date_label: String,
    pub is_today: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecurrenceSnapshot {
    pub id: String,
    pub label: String,
    pub rule: crate::parser::RecurrenceRule,
    pub description: String,
    pub enabled: bool,
    pub next_fire_at_ms: i64,
    pub last_fired_at_ms: Option<i64>,
}

impl RecurrenceSnapshot {
    pub fn from_record(rec: &RecurrenceRecord) -> Self {
        Self {
            id: rec.id.clone(),
            label: rec.label.clone(),
            description: rec.rule.describe(),
            rule: rec.rule.clone(),
            enabled: rec.enabled,
            next_fire_at_ms: rec.next_fire_at_ms,
            last_fired_at_ms: rec.last_fired_at_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PomodoroSnapshot {
    pub profile_id: String,
    pub profile_name: String,
    pub mode: PomodoroMode,
    pub phase: PomodoroPhase,
    pub status: PomodoroStatus,
    pub cycle_index: i64,
    pub cycles_before_long: i64,
    pub focus_sec: i64,
    pub short_break_sec: i64,
    pub long_break_sec: i64,
    pub prog_chunk_sec: i64,
    pub prog_max_sec: i64,
    pub prog_elapsed_sec: i64,
    pub prog_prompt: String,
    pub duration_ms: i64,
    pub remaining_ms: i64,
    pub target_at_ms: Option<i64>,
    pub linked_task_id: Option<String>,
    pub linked_task_title: Option<String>,
    pub completed_focus_today: i64,
    pub focus_seconds_today: i64,
}

impl PomodoroSnapshot {
    pub fn build(
        state: &PomodoroStateRecord,
        profile: &PomodoroProfile,
        linked_task_title: Option<String>,
        stats: PomodoroTodayStats,
        now_ms: i64,
    ) -> Self {
        let duration_ms = if state.mode == PomodoroMode::Progressive
            && matches!(state.phase, PomodoroPhase::Idle | PomodoroPhase::Focus)
        {
            state.prog_chunk_sec.max(1) * 1000
        } else {
            profile.phase_duration_ms(state.phase)
        };
        Self {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            mode: state.mode,
            phase: state.phase,
            status: state.status,
            cycle_index: state.cycle_index,
            cycles_before_long: profile.cycles_before_long,
            focus_sec: profile.focus_sec,
            short_break_sec: profile.short_break_sec,
            long_break_sec: profile.long_break_sec,
            prog_chunk_sec: state.prog_chunk_sec,
            prog_max_sec: state.prog_max_sec,
            prog_elapsed_sec: state.prog_elapsed_sec,
            prog_prompt: state.prog_prompt.clone(),
            duration_ms,
            remaining_ms: state.live_remaining_ms(now_ms),
            target_at_ms: state.target_at_ms,
            linked_task_id: state.linked_task_id.clone(),
            linked_task_title,
            completed_focus_today: stats.completed_focus_today,
            focus_seconds_today: stats.focus_seconds_today,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfigSnapshot {
    pub presets_minutes: Vec<u32>,
    pub auto_open: AutoOpen,
    pub dnd: DndConfig,
    pub sound_muted: bool,
    pub sound_volume: f64,
    pub scheduled_chime: bool,
}

impl UiConfigSnapshot {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            presets_minutes: cfg.presets_minutes.clone(),
            auto_open: cfg.auto_open.clone(),
            dnd: cfg.dnd.clone(),
            sound_muted: cfg.sound.muted,
            sound_volume: cfg.sound.volume,
            scheduled_chime: cfg.sound.scheduled_chime,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotPayload {
    pub protocol: u32,
    pub server_time_ms: i64,
    pub dnd: bool,
    pub focus_mode: bool,
    pub blocker: BlockerSnapshot,
    pub timers: Vec<TimerSnapshot>,
    pub recurrences: Vec<RecurrenceSnapshot>,
    #[serde(default)]
    pub countdowns: Vec<CountdownSnapshot>,
    #[serde(default)]
    pub hidden_calendar_countdowns: usize,
    pub pomodoro: PomodoroSnapshot,
    pub pomodoro_profiles: Vec<PomodoroProfile>,
    pub todo_lists: Vec<TodoListRecord>,
    pub tasks: Vec<TaskRecord>,
    pub config: UiConfigSnapshot,
    pub next_target_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Snapshot {
        protocol: u32,
        server_time_ms: i64,
        dnd: bool,
        focus_mode: bool,
        blocker: BlockerSnapshot,
        timers: Vec<TimerSnapshot>,
        recurrences: Vec<RecurrenceSnapshot>,
        #[serde(default)]
        countdowns: Vec<CountdownSnapshot>,
        #[serde(default)]
        hidden_calendar_countdowns: usize,
        pomodoro: PomodoroSnapshot,
        pomodoro_profiles: Vec<PomodoroProfile>,
        todo_lists: Vec<TodoListRecord>,
        tasks: Vec<TaskRecord>,
        config: UiConfigSnapshot,
        next_target_ms: Option<i64>,
    },
    Fired {
        alert_id: String,
        timer_id: String,
        kind: AlertKind,
        label: String,
        fired_at_ms: i64,
        overdue_ms: i64,
        visual_only: bool,
        away: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<PomodoroPhase>,
        #[serde(skip_serializing_if = "Option::is_none")]
        next_phase: Option<PomodoroPhase>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prog_prompt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prog_elapsed_sec: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prog_max_sec: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prog_chunk_sec: Option<i64>,
    },
    Response {
        req_id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

impl ServerMessage {
    pub fn from_snapshot(s: SnapshotPayload) -> Self {
        Self::Snapshot {
            protocol: s.protocol,
            server_time_ms: s.server_time_ms,
            dnd: s.dnd,
            focus_mode: s.focus_mode,
            blocker: s.blocker,
            timers: s.timers,
            recurrences: s.recurrences,
            countdowns: s.countdowns,
            hidden_calendar_countdowns: s.hidden_calendar_countdowns,
            pomodoro: s.pomodoro,
            pomodoro_profiles: s.pomodoro_profiles,
            todo_lists: s.todo_lists,
            tasks: s.tasks,
            config: s.config,
            next_target_ms: s.next_target_ms,
        }
    }

    pub fn ok(req_id: String, data: Value) -> Self {
        Self::Response {
            req_id,
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(req_id: String, msg: impl Into<String>) -> Self {
        Self::Response {
            req_id,
            ok: false,
            data: None,
            error: Some(msg.into()),
        }
    }

    pub fn to_ndjson_line(&self) -> String {
        let mut s = serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"type":"response","req_id":"","ok":false,"error":"serialization error"}"#.to_string()
        });
        s.push('\n');
        s
    }
}

#[derive(Debug, Clone)]
pub struct ClientRequest {
    pub req_id: String,
    pub op: ClientOp,
}

#[derive(Debug, Clone)]
pub enum ClientOp {
    Ping,
    Snapshot,
    Parse {
        text: String,
    },
    Quick {
        text: String,
    },
    TimerAdd {
        kind: TimerKind,
        duration_ms: Option<i64>,
        target_at_ms: Option<i64>,
        label: String,
    },
    TimerPause {
        id: String,
    },
    TimerResume {
        id: String,
    },
    TimerAdjust {
        id: String,
        delta_ms: i64,
    },
    TimerReset {
        id: String,
    },
    TimerSnooze {
        id: String,
        duration_ms: i64,
    },
    TimerDismiss {
        id: String,
    },
    TimerDelete {
        id: String,
    },
    PomoStart {
        profile: Option<String>,
        task_id: Option<String>,
        focus_min: Option<u32>,
        break_min: Option<u32>,
    },
    PomoPause,
    PomoResume,
    PomoSkip,
    PomoStop,
    PomoExtend,
    PomoTakeBreak,
    PomoConfigure {
        mode: Option<PomodoroMode>,
        focus_sec: Option<i64>,
        short_break_sec: Option<i64>,
        long_break_sec: Option<i64>,
        prog_chunk_sec: Option<i64>,
        prog_max_sec: Option<i64>,
    },
    PomoProfileSet {
        profile: String,
    },
    PomoProfileUpsert {
        name: String,
        focus_sec: i64,
        short_break_sec: i64,
        long_break_sec: i64,
        cycles_before_long: i64,
        auto_start_focus: bool,
        auto_start_break: bool,
    },
    PomoLinkTask {
        task_id: Option<String>,
    },
    ListAdd {
        name: String,
        slug: Option<String>,
    },
    ListRename {
        id: String,
        name: String,
    },
    ListDelete {
        id: String,
    },
    TaskAdd {
        title: String,
        list_id: Option<String>,
        parent_id: Option<String>,
        notes: String,
        priority: i64,
        due_at_ms: Option<i64>,
        due_has_time: bool,
        estimated_pomos: i64,
    },
    TaskUpdate {
        id: String,
        title: Option<String>,
        notes: Option<String>,
        priority: Option<i64>,
        due_at_ms: Option<Option<i64>>,
        due_has_time: Option<bool>,
        estimated_pomos: Option<i64>,
        sort_order: Option<f64>,
        list_id: Option<String>,
        archived: Option<bool>,
    },
    TaskToggle {
        id: String,
        completed: Option<bool>,
    },
    TaskDelete {
        id: String,
    },
    ClientSetDnd {
        dnd: bool,
    },
    SoundSet {
        muted: Option<bool>,
        volume: Option<f64>,
    },
    AlertAck {
        alert_id: String,
    },
    AlertTest {
        kind: AlertKind,
        label: String,
    },
    RecurrenceList,
    RecurrencePause {
        id: String,
    },
    RecurrenceResume {
        id: String,
    },
    RecurrenceDelete {
        id: String,
    },
    CalendarSync {
        path: Option<String>,
    },
    FocusSet {
        enabled: bool,
    },
    FocusToggle,
    BlockerAdd {
        domains: Vec<String>,
    },
    BlockerRemove {
        domains: Vec<String>,
    },
    BlockerToggle {
        domain: String,
        enabled: bool,
    },
    BlockerStatus,
    CountdownAdd {
        label: String,
        target_at_ms: i64,
        has_time: bool,
    },
    CountdownDelete {
        id: String,
    },
    CountdownHide {
        id: String,
    },
    CountdownUnhideAll,
    CountdownList,
}

pub fn parse_client_request(line: &str) -> Result<ClientRequest, (String, String)> {
    let val: Value = serde_json::from_str(line)
        .map_err(|e| (String::new(), format!("invalid json: {e}")))?;

    let obj = val
        .as_object()
        .ok_or_else(|| (String::new(), "request must be a JSON object".to_string()))?;

    let req_id = obj
        .get("req_id")
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default();

    let op_name = obj
        .get("op")
        .or_else(|| obj.get("cmd"))
        .or_else(|| obj.get("method"))
        .or_else(|| obj.get("type"))
        .and_then(Value::as_str)
        .ok_or_else(|| (req_id.clone(), "missing 'op' field".to_string()))?;

    let params_obj: &Map<String, Value> = obj
        .get("params")
        .and_then(Value::as_object)
        .unwrap_or(obj);

    let get_field = |key: &str| -> Option<&Value> {
        params_obj.get(key).or_else(|| obj.get(key))
    };

    let req_str = |key: &str| -> Result<String, (String, String)> {
        get_field(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| (req_id.clone(), format!("missing string field '{key}'")))
    };

    let opt_str = |key: &str| -> Option<String> {
        get_field(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };

    let req_i64 = |key: &str| -> Result<i64, (String, String)> {
        get_field(key)
            .and_then(Value::as_i64)
            .ok_or_else(|| (req_id.clone(), format!("missing integer field '{key}'")))
    };

    let req_bool = |key: &str| -> Result<bool, (String, String)> {
        get_field(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| (req_id.clone(), format!("missing boolean field '{key}'")))
    };

    let op = match op_name {
        "ping" => ClientOp::Ping,
        "snapshot" => ClientOp::Snapshot,
        "parse" => ClientOp::Parse {
            text: req_str("text")?,
        },
        "quick" => ClientOp::Quick {
            text: req_str("text")?,
        },
        "timer.add" => {
            let kind = match get_field("kind").and_then(Value::as_str) {
                Some(k) => TimerKind::from_str(k).map_err(|e| (req_id.clone(), e))?,
                None => TimerKind::Timer,
            };
            let duration_ms = get_field("duration_ms").and_then(Value::as_i64);
            let target_at_ms = get_field("target_at_ms").and_then(Value::as_i64);
            let label = opt_str("label").unwrap_or_default();
            ClientOp::TimerAdd {
                kind,
                duration_ms,
                target_at_ms,
                label,
            }
        }
        "timer.pause" => ClientOp::TimerPause {
            id: req_str("id")?,
        },
        "timer.resume" => ClientOp::TimerResume {
            id: req_str("id")?,
        },
        "timer.adjust" => ClientOp::TimerAdjust {
            id: req_str("id")?,
            delta_ms: req_i64("delta_ms")?,
        },
        "timer.reset" => ClientOp::TimerReset {
            id: req_str("id")?,
        },
        "timer.snooze" => {
            let id = req_str("id")?;
            let duration_ms = get_field("duration_ms")
                .and_then(Value::as_i64)
                .unwrap_or(5 * 60 * 1000);
            ClientOp::TimerSnooze { id, duration_ms }
        }
        "timer.dismiss" => ClientOp::TimerDismiss {
            id: req_str("id")?,
        },
        "timer.delete" => ClientOp::TimerDelete {
            id: req_str("id")?,
        },
        "pomo.start" => ClientOp::PomoStart {
            profile: opt_str("profile"),
            task_id: opt_str("task_id"),
            focus_min: get_field("focus_min").and_then(Value::as_u64).map(|v| v as u32),
            break_min: get_field("break_min").and_then(Value::as_u64).map(|v| v as u32),
        },
        "pomo.pause" => ClientOp::PomoPause,
        "pomo.resume" => ClientOp::PomoResume,
        "pomo.skip" => ClientOp::PomoSkip,
        "pomo.stop" | "pomo.reset" => ClientOp::PomoStop,
        "pomo.extend" => ClientOp::PomoExtend,
        "pomo.take_break" => ClientOp::PomoTakeBreak,
        "pomo.configure" => {
            let mode = match get_field("mode").and_then(Value::as_str) {
                Some(m) => Some(PomodoroMode::from_str(m).map_err(|e| (req_id.clone(), e))?),
                None => None,
            };
            ClientOp::PomoConfigure {
                mode,
                focus_sec: get_field("focus_sec").and_then(Value::as_i64),
                short_break_sec: get_field("short_break_sec")
                    .or_else(|| get_field("break_sec"))
                    .and_then(Value::as_i64),
                long_break_sec: get_field("long_break_sec").and_then(Value::as_i64),
                prog_chunk_sec: get_field("prog_chunk_sec").and_then(Value::as_i64),
                prog_max_sec: get_field("prog_max_sec").and_then(Value::as_i64),
            }
        }
        "pomo.profile.set" => ClientOp::PomoProfileSet {
            profile: req_str("profile")?,
        },
        "pomo.profile.upsert" => ClientOp::PomoProfileUpsert {
            name: req_str("name")?,
            focus_sec: req_i64("focus_sec")?,
            short_break_sec: req_i64("short_break_sec")?,
            long_break_sec: req_i64("long_break_sec")?,
            cycles_before_long: get_field("cycles_before_long")
                .and_then(Value::as_i64)
                .unwrap_or(4),
            auto_start_focus: get_field("auto_start_focus")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            auto_start_break: get_field("auto_start_break")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "pomo.link_task" => ClientOp::PomoLinkTask {
            task_id: opt_str("task_id"),
        },
        "list.add" => ClientOp::ListAdd {
            name: req_str("name")?,
            slug: opt_str("slug"),
        },
        "list.rename" => ClientOp::ListRename {
            id: req_str("id")?,
            name: req_str("name")?,
        },
        "list.delete" => ClientOp::ListDelete {
            id: req_str("id")?,
        },
        "task.add" => ClientOp::TaskAdd {
            title: req_str("title")?,
            list_id: opt_str("list_id"),
            parent_id: opt_str("parent_id"),
            notes: opt_str("notes").unwrap_or_default(),
            priority: get_field("priority").and_then(Value::as_i64).unwrap_or(0),
            due_at_ms: get_field("due_at_ms").and_then(Value::as_i64),
            due_has_time: get_field("due_has_time")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            estimated_pomos: get_field("estimated_pomos")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        },
        "task.update" => {
            let due_at_ms = match get_field("due_at_ms") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(v.as_i64()),
            };
            ClientOp::TaskUpdate {
                id: req_str("id")?,
                title: opt_str("title"),
                notes: opt_str("notes"),
                priority: get_field("priority").and_then(Value::as_i64),
                due_at_ms,
                due_has_time: get_field("due_has_time").and_then(Value::as_bool),
                estimated_pomos: get_field("estimated_pomos").and_then(Value::as_i64),
                sort_order: get_field("sort_order").and_then(Value::as_f64),
                list_id: opt_str("list_id"),
                archived: get_field("archived").and_then(Value::as_bool),
            }
        }
        "task.toggle" => ClientOp::TaskToggle {
            id: req_str("id")?,
            completed: get_field("completed").and_then(Value::as_bool),
        },
        "task.delete" => ClientOp::TaskDelete {
            id: req_str("id")?,
        },
        "client.set_dnd" => ClientOp::ClientSetDnd {
            dnd: req_bool("dnd")?,
        },
        "sound.set" => ClientOp::SoundSet {
            muted: get_field("muted").and_then(Value::as_bool),
            volume: get_field("volume").and_then(Value::as_f64),
        },
        "alert.ack" => ClientOp::AlertAck {
            alert_id: req_str("alert_id")?,
        },
        "alert.test" => {
            let kind = match get_field("kind").and_then(Value::as_str) {
                Some("reminder") => AlertKind::Reminder,
                Some("pomodoro") => AlertKind::Pomodoro,
                _ => AlertKind::Timer,
            };
            let label = opt_str("label").unwrap_or_else(|| "Test alert".to_string());
            ClientOp::AlertTest { kind, label }
        }
        "recurrence.list" => ClientOp::RecurrenceList,
        "recurrence.pause" => ClientOp::RecurrencePause { id: req_str("id")? },
        "recurrence.resume" => ClientOp::RecurrenceResume { id: req_str("id")? },
        "recurrence.delete" => ClientOp::RecurrenceDelete { id: req_str("id")? },
        "calendar.sync" => ClientOp::CalendarSync {
            path: opt_str("path"),
        },
        "focus.set" => ClientOp::FocusSet {
            enabled: req_bool("enabled")?,
        },
        "focus.toggle" => ClientOp::FocusToggle,
        "blocker.add" => {
            let mut domains: Vec<String> = Vec::new();
            if let Some(arr) = get_field("domains").and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        domains.push(s.to_string());
                    }
                }
            } else if let Some(s) = opt_str("domain") {
                domains.push(s);
            }
            if domains.is_empty() {
                return Err((req_id, "missing 'domains' or 'domain' field".to_string()));
            }
            ClientOp::BlockerAdd { domains }
        }
        "blocker.remove" => {
            let mut domains: Vec<String> = Vec::new();
            if let Some(arr) = get_field("domains").and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        domains.push(s.to_string());
                    }
                }
            } else if let Some(s) = opt_str("domain") {
                domains.push(s);
            }
            if domains.is_empty() {
                return Err((req_id, "missing 'domains' or 'domain' field".to_string()));
            }
            ClientOp::BlockerRemove { domains }
        }
        "blocker.toggle" => ClientOp::BlockerToggle {
            domain: req_str("domain")?,
            enabled: req_bool("enabled")?,
        },
        "blocker.status" => ClientOp::BlockerStatus,
        "countdown.add" => ClientOp::CountdownAdd {
            label: req_str("label")?,
            target_at_ms: req_i64("target_at_ms")?,
            has_time: get_field("has_time")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "countdown.delete" => ClientOp::CountdownDelete {
            id: req_str("id")?,
        },
        "countdown.hide" => ClientOp::CountdownHide {
            id: req_str("id")?,
        },
        "countdown.unhide_all" => ClientOp::CountdownUnhideAll,
        "countdown.list" => ClientOp::CountdownList,
        other => {
            return Err((req_id, format!("unknown op '{other}'")));
        }
    };

    Ok(ClientRequest { req_id, op })
}
