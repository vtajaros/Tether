use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use uuid::Uuid;

use crate::paths::now_epoch_ms;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sync_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS todo_lists (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    slug          TEXT NOT NULL UNIQUE,
    sort_order    REAL NOT NULL DEFAULT 0,
    archived      INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    deleted_at_ms INTEGER
);

CREATE TABLE IF NOT EXISTS tasks (
    id              TEXT PRIMARY KEY,
    list_id         TEXT NOT NULL REFERENCES todo_lists(id) ON DELETE CASCADE,
    parent_id       TEXT REFERENCES tasks(id) ON DELETE CASCADE,
    title           TEXT NOT NULL,
    notes           TEXT NOT NULL DEFAULT '',
    completed       INTEGER NOT NULL DEFAULT 0,
    completed_at_ms INTEGER,
    archived        INTEGER NOT NULL DEFAULT 0,
    priority        INTEGER NOT NULL DEFAULT 0 CHECK(priority BETWEEN 0 AND 3),
    due_at_ms       INTEGER,
    due_has_time    INTEGER NOT NULL DEFAULT 0,
    estimated_pomos INTEGER NOT NULL DEFAULT 0,
    completed_pomos INTEGER NOT NULL DEFAULT 0,
    sort_order      REAL NOT NULL DEFAULT 0,
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    deleted_at_ms   INTEGER
);

CREATE TABLE IF NOT EXISTS timers (
    id                   TEXT PRIMARY KEY,
    kind                 TEXT NOT NULL CHECK(kind IN ('timer', 'reminder')),
    label                TEXT NOT NULL DEFAULT '',
    state                TEXT NOT NULL CHECK(state IN ('running', 'paused', 'fired', 'dismissed', 'cancelled')),
    duration_ms          INTEGER NOT NULL DEFAULT 0,
    remaining_ms         INTEGER NOT NULL DEFAULT 0,
    target_at_ms         INTEGER,
    fired_at_ms          INTEGER,
    snooze_count         INTEGER NOT NULL DEFAULT 0,
    source_task_id       TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    is_scheduled         INTEGER NOT NULL DEFAULT 0,
    source_recurrence_id TEXT,
    created_at_ms        INTEGER NOT NULL,
    updated_at_ms        INTEGER NOT NULL,
    deleted_at_ms        INTEGER
);

CREATE TABLE IF NOT EXISTS recurrences (
    id               TEXT PRIMARY KEY,
    label            TEXT NOT NULL DEFAULT '',
    rule_json        TEXT NOT NULL,
    enabled          INTEGER NOT NULL DEFAULT 1,
    next_fire_at_ms  INTEGER NOT NULL,
    last_fired_at_ms INTEGER,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL,
    deleted_at_ms    INTEGER
);

CREATE TABLE IF NOT EXISTS pomodoro_profiles (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    focus_sec          INTEGER NOT NULL,
    short_break_sec    INTEGER NOT NULL,
    long_break_sec     INTEGER NOT NULL,
    cycles_before_long INTEGER NOT NULL,
    auto_start_focus   INTEGER NOT NULL DEFAULT 0,
    auto_start_break   INTEGER NOT NULL DEFAULT 0,
    is_builtin         INTEGER NOT NULL DEFAULT 0,
    updated_at_ms      INTEGER NOT NULL,
    deleted_at_ms      INTEGER
);

CREATE TABLE IF NOT EXISTS pomodoro_state (
    id             INTEGER PRIMARY KEY CHECK(id = 1),
    profile_id     TEXT NOT NULL REFERENCES pomodoro_profiles(id),
    phase          TEXT NOT NULL CHECK(phase IN ('idle', 'focus', 'short_break', 'long_break')),
    status         TEXT NOT NULL CHECK(status IN ('idle', 'running', 'paused', 'awaiting_next')),
    cycle_index    INTEGER NOT NULL DEFAULT 0,
    remaining_ms   INTEGER NOT NULL DEFAULT 0,
    target_at_ms   INTEGER,
    linked_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    updated_at_ms  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS pomodoro_sessions (
    id             TEXT PRIMARY KEY,
    profile_id     TEXT REFERENCES pomodoro_profiles(id) ON DELETE SET NULL,
    phase          TEXT NOT NULL CHECK(phase IN ('focus', 'short_break', 'long_break')),
    linked_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    started_at_ms  INTEGER NOT NULL,
    ended_at_ms    INTEGER NOT NULL,
    duration_sec   INTEGER NOT NULL,
    completed      INTEGER NOT NULL DEFAULT 1,
    updated_at_ms  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_timers_active_target
    ON timers(target_at_ms) WHERE state = 'running' AND deleted_at_ms IS NULL;
CREATE INDEX IF NOT EXISTS idx_timers_sync ON timers(updated_at_ms);
CREATE INDEX IF NOT EXISTS idx_tasks_list_order
    ON tasks(list_id, parent_id, archived, sort_order) WHERE deleted_at_ms IS NULL;
CREATE INDEX IF NOT EXISTS idx_tasks_due
    ON tasks(due_at_ms) WHERE completed = 0 AND due_at_ms IS NOT NULL AND deleted_at_ms IS NULL;
CREATE INDEX IF NOT EXISTS idx_tasks_sync ON tasks(updated_at_ms);
CREATE INDEX IF NOT EXISTS idx_pomo_sessions_day
    ON pomodoro_sessions(started_at_ms, phase, completed);
CREATE INDEX IF NOT EXISTS idx_recurrences_next_fire
    ON recurrences(next_fire_at_ms) WHERE enabled = 1 AND deleted_at_ms IS NULL;

CREATE TABLE IF NOT EXISTS blocked_sites (
    domain        TEXT PRIMARY KEY,
    enabled       INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS countdowns (
    id            TEXT PRIMARY KEY,
    label         TEXT NOT NULL,
    target_at_ms  INTEGER NOT NULL,
    has_time      INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    deleted_at_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_countdowns_target
    ON countdowns(target_at_ms) WHERE deleted_at_ms IS NULL;

CREATE TABLE IF NOT EXISTS hidden_calendar_countdowns (
    event_key    TEXT PRIMARY KEY,
    hidden_at_ms INTEGER NOT NULL
);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerKind {
    Timer,
    Reminder,
}

impl TimerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Reminder => "reminder",
        }
    }

    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "timer" => Ok(Self::Timer),
            "reminder" => Ok(Self::Reminder),
            _ => Err(format!("invalid timer kind: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerState {
    Running,
    Paused,
    Fired,
    Dismissed,
    Cancelled,
}

impl TimerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Fired => "fired",
            Self::Dismissed => "dismissed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "fired" => Ok(Self::Fired),
            "dismissed" => Ok(Self::Dismissed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(format!("invalid timer state: {s}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerRecord {
    pub id: String,
    pub kind: TimerKind,
    pub label: String,
    pub state: TimerState,
    pub duration_ms: i64,
    pub remaining_ms: i64,
    pub target_at_ms: Option<i64>,
    pub fired_at_ms: Option<i64>,
    pub snooze_count: i64,
    pub source_task_id: Option<String>,
    pub is_scheduled: bool,
    pub source_recurrence_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecurrenceRecord {
    pub id: String,
    pub label: String,
    pub rule: crate::parser::RecurrenceRule,
    pub enabled: bool,
    pub next_fire_at_ms: i64,
    pub last_fired_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountdownRecord {
    pub id: String,
    pub label: String,
    pub target_at_ms: i64,
    pub has_time: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl TimerRecord {
    pub fn live_remaining_and_overdue(&self, now_ms: i64) -> (i64, i64) {
        match self.state {
            TimerState::Running => {
                let rem = self
                    .target_at_ms
                    .map(|t| (t - now_ms).max(0))
                    .unwrap_or(self.remaining_ms.max(0));
                (rem, 0)
            }
            TimerState::Paused => (self.remaining_ms.max(0), 0),
            TimerState::Fired => {
                let fired_at = self.fired_at_ms.or(self.target_at_ms).unwrap_or(now_ms);
                (0, (now_ms - fired_at).max(0))
            }
            TimerState::Dismissed | TimerState::Cancelled => (0, 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroPhase {
    Idle,
    Focus,
    ShortBreak,
    LongBreak,
}

impl PomodoroPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Focus => "focus",
            Self::ShortBreak => "short_break",
            Self::LongBreak => "long_break",
        }
    }

    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "idle" => Ok(Self::Idle),
            "focus" => Ok(Self::Focus),
            "short_break" => Ok(Self::ShortBreak),
            "long_break" => Ok(Self::LongBreak),
            _ => Err(format!("invalid pomodoro phase: {s}")),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Focus => "Focus",
            Self::ShortBreak => "Short Break",
            Self::LongBreak => "Long Break",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroStatus {
    Idle,
    Running,
    Paused,
    AwaitingNext,
}

impl PomodoroStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::AwaitingNext => "awaiting_next",
        }
    }

    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "idle" => Ok(Self::Idle),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "awaiting_next" => Ok(Self::AwaitingNext),
            _ => Err(format!("invalid pomodoro status: {s}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PomodoroProfile {
    pub id: String,
    pub name: String,
    pub focus_sec: i64,
    pub short_break_sec: i64,
    pub long_break_sec: i64,
    pub cycles_before_long: i64,
    pub auto_start_focus: bool,
    pub auto_start_break: bool,
    pub is_builtin: bool,
    pub updated_at_ms: i64,
}

impl PomodoroProfile {
    pub fn phase_duration_ms(&self, phase: PomodoroPhase) -> i64 {
        let secs = match phase {
            PomodoroPhase::Idle | PomodoroPhase::Focus => self.focus_sec,
            PomodoroPhase::ShortBreak => self.short_break_sec,
            PomodoroPhase::LongBreak => self.long_break_sec,
        };
        secs.max(1) * 1000
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroMode {
    Classic,
    Progressive,
}

impl PomodoroMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Progressive => "progressive",
        }
    }

    pub fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "classic" => Ok(Self::Classic),
            "progressive" => Ok(Self::Progressive),
            _ => Err(format!("invalid pomodoro mode: {s}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PomodoroStateRecord {
    pub profile_id: String,
    pub phase: PomodoroPhase,
    pub status: PomodoroStatus,
    pub cycle_index: i64,
    pub remaining_ms: i64,
    pub target_at_ms: Option<i64>,
    pub linked_task_id: Option<String>,
    pub updated_at_ms: i64,
    pub mode: PomodoroMode,
    pub prog_chunk_sec: i64,
    pub prog_max_sec: i64,
    pub prog_elapsed_sec: i64,
    pub prog_prompt: String,
}

impl PomodoroStateRecord {
    pub fn live_remaining_ms(&self, now_ms: i64) -> i64 {
        match self.status {
            PomodoroStatus::Running => self
                .target_at_ms
                .map(|t| (t - now_ms).max(0))
                .unwrap_or(self.remaining_ms.max(0)),
            _ => self.remaining_ms.max(0),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PomodoroTodayStats {
    pub completed_focus_today: i64,
    pub focus_seconds_today: i64,
}

#[derive(Debug, Clone)]
pub struct PomodoroFiredInfo {
    pub completed_phase: PomodoroPhase,
    pub next_phase: PomodoroPhase,
    pub next_status: PomodoroStatus,
    pub profile_name: String,
    pub linked_task_id: Option<String>,
    pub linked_task_title: Option<String>,
    pub fired_at_ms: i64,
    pub cycle_index: i64,
    pub mode: PomodoroMode,
    pub prog_prompt: Option<String>,
    pub prog_elapsed_sec: i64,
    pub prog_max_sec: i64,
    pub prog_chunk_sec: i64,
}

#[derive(Debug, Clone, Default)]
pub struct PomodoroConfigPatch {
    pub mode: Option<PomodoroMode>,
    pub focus_sec: Option<i64>,
    pub short_break_sec: Option<i64>,
    pub long_break_sec: Option<i64>,
    pub prog_chunk_sec: Option<i64>,
    pub prog_max_sec: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoListRecord {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub sort_order: f64,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub list_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub notes: String,
    pub completed: bool,
    pub completed_at_ms: Option<i64>,
    pub archived: bool,
    pub priority: i64,
    pub due_at_ms: Option<i64>,
    pub due_has_time: bool,
    pub estimated_pomos: i64,
    pub completed_pomos: i64,
    pub sort_order: f64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NewTaskInput {
    pub list_id_or_slug: Option<String>,
    pub parent_id: Option<String>,
    pub title: String,
    pub notes: String,
    pub priority: i64,
    pub due_at_ms: Option<i64>,
    pub due_has_time: bool,
    pub estimated_pomos: i64,
}

#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub priority: Option<i64>,
    pub due_at_ms: Option<Option<i64>>,
    pub due_has_time: Option<bool>,
    pub estimated_pomos: Option<i64>,
    pub sort_order: Option<f64>,
    pub list_id_or_slug: Option<String>,
    pub archived: Option<bool>,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create db dir {}: {e}", parent.display()))?;
        }

        let conn = Connection::open(path)
            .map_err(|e| format!("failed to open sqlite db {}: {e}", path.display()))?;

        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;",
        )
        .map_err(|e| format!("failed to apply sqlite pragmas: {e}"))?;

        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| format!("failed to initialize sqlite schema: {e}"))?;

        let mut db = Self { conn };
        db.migrate_progressive_columns()?;
        db.migrate_timer_scheduled_columns()?;
        db.seed_first_boot()?;
        Ok(db)
    }

    fn migrate_progressive_columns(&self) -> Result<(), String> {
        let mut existing = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("PRAGMA table_info(pomodoro_state)")
                .map_err(|e| format!("failed to inspect pomodoro_state columns: {e}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| format!("failed to read table_info: {e}"))?;
            for r in rows {
                existing.push(r.map_err(|e| format!("table_info row error: {e}"))?);
            }
        }

        let additions = [
            ("mode", "ALTER TABLE pomodoro_state ADD COLUMN mode TEXT NOT NULL DEFAULT 'classic'"),
            ("prog_chunk_sec", "ALTER TABLE pomodoro_state ADD COLUMN prog_chunk_sec INTEGER NOT NULL DEFAULT 600"),
            ("prog_max_sec", "ALTER TABLE pomodoro_state ADD COLUMN prog_max_sec INTEGER NOT NULL DEFAULT 1800"),
            ("prog_elapsed_sec", "ALTER TABLE pomodoro_state ADD COLUMN prog_elapsed_sec INTEGER NOT NULL DEFAULT 0"),
            ("prog_prompt", "ALTER TABLE pomodoro_state ADD COLUMN prog_prompt TEXT NOT NULL DEFAULT ''"),
        ];

        for (col, ddl) in additions {
            if !existing.iter().any(|c| c == col) {
                self.conn
                    .execute_batch(ddl)
                    .map_err(|e| format!("failed migrating column {col}: {e}"))?;
            }
        }
        Ok(())
    }

    fn migrate_timer_scheduled_columns(&self) -> Result<(), String> {
        let mut existing = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("PRAGMA table_info(timers)")
                .map_err(|e| format!("failed to inspect timers columns: {e}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| format!("failed to read timers table_info: {e}"))?;
            for r in rows {
                existing.push(r.map_err(|e| format!("table_info row error: {e}"))?);
            }
        }

        let additions = [
            (
                "is_scheduled",
                "ALTER TABLE timers ADD COLUMN is_scheduled INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "source_recurrence_id",
                "ALTER TABLE timers ADD COLUMN source_recurrence_id TEXT",
            ),
            (
                "external_uid",
                "ALTER TABLE timers ADD COLUMN external_uid TEXT",
            ),
        ];

        for (col, ddl) in additions {
            if !existing.iter().any(|c| c == col) {
                self.conn
                    .execute_batch(ddl)
                    .map_err(|e| format!("failed migrating timers column {col}: {e}"))?;
            }
        }
        Ok(())
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    fn seed_first_boot(&mut self) -> Result<(), String> {
        let now = now_epoch_ms();
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("seed transaction start failed: {e}"))?;

        tx.execute(
            "INSERT OR IGNORE INTO sync_meta (key, value) VALUES ('schema_version', '1')",
            [],
        )
        .map_err(|e| format!("seed schema_version failed: {e}"))?;

        let device_id = Uuid::now_v7().to_string();
        tx.execute(
            "INSERT OR IGNORE INTO sync_meta (key, value) VALUES ('device_id', ?1)",
            params![device_id],
        )
        .map_err(|e| format!("seed device_id failed: {e}"))?;

        let profiles = [
            ("classic", 25 * 60, 5 * 60, 15 * 60, 4),
            ("deep-50", 50 * 60, 10 * 60, 20 * 60, 4),
            ("deep-90", 90 * 60, 20 * 60, 30 * 60, 2),
        ];

        for (name, focus, short_b, long_b, cycles) in profiles {
            let id = Uuid::now_v7().to_string();
            tx.execute(
                "INSERT OR IGNORE INTO pomodoro_profiles
                    (id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                     auto_start_focus, auto_start_break, is_builtin, updated_at_ms, deleted_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, 1, ?7, NULL)",
                params![id, name, focus, short_b, long_b, cycles, now],
            )
            .map_err(|e| format!("seed pomodoro profile {name} failed: {e}"))?;
        }

        let classic_id: String = tx
            .query_row(
                "SELECT id FROM pomodoro_profiles WHERE name = 'classic'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("lookup classic profile failed: {e}"))?;

        tx.execute(
            "INSERT OR IGNORE INTO pomodoro_state
                (id, profile_id, phase, status, cycle_index, remaining_ms, target_at_ms, linked_task_id, updated_at_ms)
             VALUES (1, ?1, 'idle', 'idle', 0, ?2, NULL, NULL, ?3)",
            params![classic_id, 25 * 60 * 1000_i64, now],
        )
        .map_err(|e| format!("seed pomodoro_state failed: {e}"))?;

        let inbox_id = Uuid::now_v7().to_string();
        tx.execute(
            "INSERT OR IGNORE INTO todo_lists
                (id, name, slug, sort_order, archived, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?1, 'Inbox', 'inbox', 0, 0, ?2, ?2, NULL)",
            params![inbox_id, now],
        )
        .map_err(|e| format!("seed inbox list failed: {e}"))?;

        tx.commit()
            .map_err(|e| format!("seed transaction commit failed: {e}"))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Timers & Reminders
    // -------------------------------------------------------------------------

    fn row_to_timer(row: &rusqlite::Row<'_>) -> rusqlite::Result<TimerRecord> {
        let kind_str: String = row.get(1)?;
        let state_str: String = row.get(3)?;
        let kind = TimerKind::from_str(&kind_str).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?;
        let state = TimerState::from_str(&state_str).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?;
        Ok(TimerRecord {
            id: row.get(0)?,
            kind,
            label: row.get(2)?,
            state,
            duration_ms: row.get(4)?,
            remaining_ms: row.get(5)?,
            target_at_ms: row.get(6)?,
            fired_at_ms: row.get(7)?,
            snooze_count: row.get(8)?,
            source_task_id: row.get(9)?,
            is_scheduled: row.get::<_, i64>(10)? != 0,
            source_recurrence_id: row.get(11)?,
            created_at_ms: row.get(12)?,
            updated_at_ms: row.get(13)?,
            deleted_at_ms: row.get(14)?,
        })
    }

    pub fn resolve_timer(&self, id_or_prefix: &str) -> Result<TimerRecord, String> {
        let trimmed = id_or_prefix.trim();
        if trimmed.is_empty() {
            return Err("timer id is required".to_string());
        }

        if let Some(exact) = self
            .conn
            .query_row(
                "SELECT id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                        fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                        created_at_ms, updated_at_ms, deleted_at_ms
                 FROM timers
                 WHERE id = ?1 AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_timer,
            )
            .optional()
            .map_err(|e| format!("db error looking up timer: {e}"))?
        {
            return Ok(exact);
        }

        let pattern = format!("{trimmed}%");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                        fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                        created_at_ms, updated_at_ms, deleted_at_ms
                 FROM timers
                 WHERE id LIKE ?1 AND deleted_at_ms IS NULL
                 LIMIT 2",
            )
            .map_err(|e| format!("db error preparing prefix lookup: {e}"))?;

        let mut rows = stmt
            .query_map(params![pattern], Self::row_to_timer)
            .map_err(|e| format!("db error querying prefix: {e}"))?;

        let first = match rows.next() {
            Some(r) => r.map_err(|e| format!("db error reading timer row: {e}"))?,
            None => return Err(format!("timer not found: {trimmed}")),
        };
        if rows.next().is_some() {
            return Err(format!("ambiguous timer id prefix: {trimmed}"));
        }
        Ok(first)
    }

    pub fn list_active_timers(&self) -> Result<Vec<TimerRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                        fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                        created_at_ms, updated_at_ms, deleted_at_ms
                 FROM timers
                 WHERE deleted_at_ms IS NULL AND state IN ('running', 'paused', 'fired')
                 ORDER BY
                    CASE state
                        WHEN 'fired' THEN 0
                        WHEN 'running' THEN 1
                        WHEN 'paused' THEN 2
                        ELSE 3
                    END,
                    COALESCE(fired_at_ms, target_at_ms, created_at_ms) ASC",
            )
            .map_err(|e| format!("db error preparing list_active_timers: {e}"))?;

        let iter = stmt
            .query_map([], Self::row_to_timer)
            .map_err(|e| format!("db error listing timers: {e}"))?;

        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| format!("db error decoding timer: {e}"))?);
        }
        Ok(out)
    }

    pub fn earliest_running_target(&self) -> Result<Option<i64>, String> {
        let timer_min: Option<i64> = self
            .conn
            .query_row(
                "SELECT MIN(target_at_ms) FROM timers
                 WHERE state = 'running' AND deleted_at_ms IS NULL AND target_at_ms IS NOT NULL",
                [],
                |row| row.get::<_, Option<i64>>(0),
            )
            .map_err(|e| format!("db error querying earliest timer target: {e}"))?;

        let pomo_target: Option<i64> = self
            .conn
            .query_row(
                "SELECT target_at_ms FROM pomodoro_state
                 WHERE id = 1 AND status = 'running' AND target_at_ms IS NOT NULL",
                [],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map_err(|e| format!("db error querying pomodoro target: {e}"))?
            .flatten();

        let rec_min: Option<i64> = self
            .conn
            .query_row(
                "SELECT MIN(next_fire_at_ms) FROM recurrences
                 WHERE enabled = 1 AND deleted_at_ms IS NULL",
                [],
                |row| row.get::<_, Option<i64>>(0),
            )
            .map_err(|e| format!("db error querying earliest recurrence target: {e}"))?;

        let mut best: Option<i64> = None;
        for cand in [timer_min, pomo_target, rec_min].into_iter().flatten() {
            best = Some(match best {
                Some(b) => b.min(cand),
                None => cand,
            });
        }
        Ok(best)
    }

    pub fn add_timer(
        &self,
        kind: TimerKind,
        label: &str,
        duration_ms: i64,
        target_at_ms: i64,
        now_ms: i64,
    ) -> Result<TimerRecord, String> {
        self.add_timer_with_flags(kind, label, duration_ms, target_at_ms, false, None, now_ms)
    }

    pub fn add_timer_with_flags(
        &self,
        kind: TimerKind,
        label: &str,
        duration_ms: i64,
        target_at_ms: i64,
        is_scheduled: bool,
        source_recurrence_id: Option<&str>,
        now_ms: i64,
    ) -> Result<TimerRecord, String> {
        let id = Uuid::now_v7().to_string();
        let remaining_ms = (target_at_ms - now_ms).max(0);
        self.conn
            .execute(
                "INSERT INTO timers
                    (id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                     fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                     created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, ?2, ?3, 'running', ?4, ?5, ?6, NULL, 0, NULL, ?7, ?8, ?9, ?9, NULL)",
                params![
                    id,
                    kind.as_str(),
                    label,
                    duration_ms.max(0),
                    remaining_ms,
                    target_at_ms,
                    if is_scheduled { 1_i64 } else { 0_i64 },
                    source_recurrence_id,
                    now_ms
                ],
            )
            .map_err(|e| format!("db error inserting timer: {e}"))?;

        self.resolve_timer(&id)
    }

    pub fn fire_due_timers(&mut self, now_ms: i64) -> Result<Vec<TimerRecord>, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("failed to start fire_due_timers tx: {e}"))?;

        let due_ids: Vec<(String, i64)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, target_at_ms FROM timers
                     WHERE state = 'running'
                       AND deleted_at_ms IS NULL
                       AND target_at_ms IS NOT NULL
                       AND target_at_ms <= ?1
                     ORDER BY target_at_ms ASC",
                )
                .map_err(|e| format!("failed to query due timers: {e}"))?;

            let rows = stmt
                .query_map(params![now_ms], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(|e| format!("failed to iterate due timers: {e}"))?;

            let mut list = Vec::new();
            for r in rows {
                list.push(r.map_err(|e| format!("failed to read due timer row: {e}"))?);
            }
            list
        };

        if due_ids.is_empty() {
            return Ok(Vec::new());
        }

        for (id, target_at_ms) in &due_ids {
            tx.execute(
                "UPDATE timers
                 SET state = 'fired',
                     remaining_ms = 0,
                     fired_at_ms = ?1,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![target_at_ms, now_ms, id],
            )
            .map_err(|e| format!("failed to mark timer {id} fired: {e}"))?;
        }

        let mut fired = Vec::with_capacity(due_ids.len());
        for (id, _) in &due_ids {
            let rec = tx
                .query_row(
                    "SELECT id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                            fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                            created_at_ms, updated_at_ms, deleted_at_ms
                     FROM timers WHERE id = ?1",
                    params![id],
                    Self::row_to_timer,
                )
                .map_err(|e| format!("failed to reload fired timer {id}: {e}"))?;
            fired.push(rec);
        }

        tx.commit()
            .map_err(|e| format!("failed to commit fire_due_timers tx: {e}"))?;

        Ok(fired)
    }

    // -------------------------------------------------------------------------
    // Recurrences
    // -------------------------------------------------------------------------

    fn row_to_recurrence(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecurrenceRecord> {
        let rule_json: String = row.get(2)?;
        let rule: crate::parser::RecurrenceRule = serde_json::from_str(&rule_json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?;
        Ok(RecurrenceRecord {
            id: row.get(0)?,
            label: row.get(1)?,
            rule,
            enabled: row.get::<_, i64>(3)? != 0,
            next_fire_at_ms: row.get(4)?,
            last_fired_at_ms: row.get(5)?,
            created_at_ms: row.get(6)?,
            updated_at_ms: row.get(7)?,
        })
    }

    pub fn add_recurrence(
        &self,
        label: &str,
        rule: &crate::parser::RecurrenceRule,
        next_fire_at_ms: i64,
        now_ms: i64,
    ) -> Result<RecurrenceRecord, String> {
        let id = Uuid::now_v7().to_string();
        let rule_json =
            serde_json::to_string(rule).map_err(|e| format!("failed to serialize rule: {e}"))?;
        self.conn
            .execute(
                "INSERT INTO recurrences
                    (id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                     created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, ?2, ?3, 1, ?4, NULL, ?5, ?5, NULL)",
                params![id, label, rule_json, next_fire_at_ms, now_ms],
            )
            .map_err(|e| format!("db error inserting recurrence: {e}"))?;
        self.resolve_recurrence(&id)
    }

    pub fn list_recurrences(&self, include_disabled: bool) -> Result<Vec<RecurrenceRecord>, String> {
        let sql = if include_disabled {
            "SELECT id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                    created_at_ms, updated_at_ms
             FROM recurrences
             WHERE deleted_at_ms IS NULL
             ORDER BY enabled DESC, next_fire_at_ms ASC"
        } else {
            "SELECT id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                    created_at_ms, updated_at_ms
             FROM recurrences
             WHERE deleted_at_ms IS NULL AND enabled = 1
             ORDER BY next_fire_at_ms ASC"
        };
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| format!("db error preparing list_recurrences: {e}"))?;
        let iter = stmt
            .query_map([], Self::row_to_recurrence)
            .map_err(|e| format!("db error listing recurrences: {e}"))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| format!("db error decoding recurrence: {e}"))?);
        }
        Ok(out)
    }

    pub fn resolve_recurrence(&self, query: &str) -> Result<RecurrenceRecord, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err("recurrence id or label is required".to_string());
        }
        // 1. Exact ID
        if let Some(exact) = self
            .conn
            .query_row(
                "SELECT id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                        created_at_ms, updated_at_ms
                 FROM recurrences
                 WHERE id = ?1 AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_recurrence,
            )
            .optional()
            .map_err(|e| format!("db error looking up recurrence: {e}"))?
        {
            return Ok(exact);
        }

        // 2. ID prefix or case-insensitive label match
        let id_pat = format!("{trimmed}%");
        let label_pat = format!("%{}%", trimmed.to_ascii_lowercase());
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                        created_at_ms, updated_at_ms
                 FROM recurrences
                 WHERE deleted_at_ms IS NULL
                   AND (id LIKE ?1 OR LOWER(label) LIKE ?2)
                 ORDER BY created_at_ms DESC
                 LIMIT 2",
            )
            .map_err(|e| format!("db error preparing recurrence lookup: {e}"))?;
        let mut rows = stmt
            .query_map(params![id_pat, label_pat], Self::row_to_recurrence)
            .map_err(|e| format!("db error querying recurrence: {e}"))?;
        let first = match rows.next() {
            Some(Ok(r)) => r,
            Some(Err(e)) => return Err(format!("db error decoding recurrence: {e}")),
            None => return Err(format!("recurrence not found: {trimmed}")),
        };
        if rows.next().is_some() {
            return Err(format!("ambiguous recurrence match: {trimmed}"));
        }
        Ok(first)
    }

    pub fn set_recurrence_enabled(
        &self,
        id_or_query: &str,
        enabled: bool,
        next_fire_at_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<RecurrenceRecord, String> {
        let rec = self.resolve_recurrence(id_or_query)?;
        let next_ms = next_fire_at_ms.unwrap_or(rec.next_fire_at_ms);
        self.conn
            .execute(
                "UPDATE recurrences
                 SET enabled = ?1, next_fire_at_ms = ?2, updated_at_ms = ?3
                 WHERE id = ?4",
                params![if enabled { 1_i64 } else { 0_i64 }, next_ms, now_ms, rec.id],
            )
            .map_err(|e| format!("db error updating recurrence: {e}"))?;
        self.resolve_recurrence(&rec.id)
    }

    pub fn delete_recurrence(
        &self,
        id_or_query: &str,
        now_ms: i64,
    ) -> Result<RecurrenceRecord, String> {
        let rec = self.resolve_recurrence(id_or_query)?;
        self.conn
            .execute(
                "UPDATE recurrences SET deleted_at_ms = ?1, updated_at_ms = ?1 WHERE id = ?2",
                params![now_ms, rec.id],
            )
            .map_err(|e| format!("db error deleting recurrence: {e}"))?;
        Ok(rec)
    }

    /// Fire all due recurrences (`next_fire_at_ms <= now_ms`):
    /// - Spawns a normal one-shot `timers` row in `'fired'` state with `is_scheduled = 1`
    ///   and `source_recurrence_id = rec.id` (so Snooze/Dismiss work identically to other alerts).
    /// - Advances `recurrences.next_fire_at_ms` to the next occurrence strictly after `now_ms`
    ///   so missed occurrences while asleep only fire once on wake.
    pub fn fire_due_recurrences(
        &mut self,
        now_ms: i64,
        tz: &impl crate::parser::TimeZone,
    ) -> Result<Vec<(TimerRecord, RecurrenceRecord, i64)>, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("failed to start fire_due_recurrences tx: {e}"))?;

        let due: Vec<RecurrenceRecord> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, label, rule_json, enabled, next_fire_at_ms, last_fired_at_ms,
                            created_at_ms, updated_at_ms
                     FROM recurrences
                     WHERE enabled = 1 AND deleted_at_ms IS NULL AND next_fire_at_ms <= ?1
                     ORDER BY next_fire_at_ms ASC",
                )
                .map_err(|e| format!("failed to query due recurrences: {e}"))?;
            let iter = stmt
                .query_map(params![now_ms], Self::row_to_recurrence)
                .map_err(|e| format!("failed to read due recurrences: {e}"))?;
            let mut v = Vec::new();
            for item in iter {
                v.push(item.map_err(|e| format!("failed to decode due recurrence: {e}"))?);
            }
            v
        };

        if due.is_empty() {
            return Ok(Vec::new());
        }

        let mut results = Vec::with_capacity(due.len());
        for mut rec in due {
            let scheduled_at = rec.next_fire_at_ms;
            let overdue_ms = (now_ms - scheduled_at).max(0);
            let next_ms = rec.rule.next_occurrence_ms(now_ms, tz)?;

            tx.execute(
                "UPDATE recurrences
                 SET next_fire_at_ms = ?1, last_fired_at_ms = ?2, updated_at_ms = ?2
                 WHERE id = ?3",
                params![next_ms, now_ms, rec.id],
            )
            .map_err(|e| format!("failed to advance recurrence {}: {e}", rec.id))?;

            let timer_id = Uuid::now_v7().to_string();
            let label = if overdue_ms > 60_000 {
                if rec.label.is_empty() {
                    format!("Missed: {}", rec.rule.describe())
                } else {
                    format!("{} (missed)", rec.label)
                }
            } else if rec.label.is_empty() {
                rec.rule.describe()
            } else {
                rec.label.clone()
            };

            tx.execute(
                "INSERT INTO timers
                    (id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                     fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                     created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, 'reminder', ?2, 'fired', 0, 0, ?3, ?4, 0, NULL, 1, ?5, ?4, ?4, NULL)",
                params![timer_id, label, scheduled_at, now_ms, rec.id],
            )
            .map_err(|e| format!("failed to spawn fired reminder for recurrence: {e}"))?;

            let timer = tx
                .query_row(
                    "SELECT id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                            fired_at_ms, snooze_count, source_task_id, is_scheduled, source_recurrence_id,
                            created_at_ms, updated_at_ms, deleted_at_ms
                     FROM timers WHERE id = ?1",
                    params![timer_id],
                    Self::row_to_timer,
                )
                .map_err(|e| format!("failed to reload spawned recurrence timer: {e}"))?;

            rec.next_fire_at_ms = next_ms;
            rec.last_fired_at_ms = Some(now_ms);
            rec.updated_at_ms = now_ms;
            results.push((timer, rec, overdue_ms));
        }

        tx.commit()
            .map_err(|e| format!("failed to commit fire_due_recurrences tx: {e}"))?;

        Ok(results)
    }

    /// Idempotently import upcoming calendar events as scheduled reminders.
    /// Returns `(added_count, skipped_count)`.
    pub fn sync_calendar_events(
        &self,
        events: &[crate::calendar::CalendarEvent],
        lead_minutes: u32,
        lookahead_days: u32,
        now_ms: i64,
    ) -> Result<(usize, usize), String> {
        let lead_ms = (lead_minutes as i64) * 60_000;
        let horizon_ms = now_ms + (lookahead_days as i64) * 86_400_000;
        let mut added = 0;
        let mut skipped = 0;

        for ev in events {
            let fire_at_ms = if ev.all_day {
                ev.start_at_ms
            } else {
                ev.start_at_ms - lead_ms
            };
            if fire_at_ms <= now_ms || ev.start_at_ms > horizon_ms {
                skipped += 1;
                continue;
            }
            let exists: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM timers WHERE external_uid = ?1 AND deleted_at_ms IS NULL LIMIT 1",
                    params![ev.uid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| format!("db error checking external_uid: {e}"))?;

            if exists.is_some() {
                skipped += 1;
                continue;
            }

            let id = Uuid::now_v7().to_string();
            let remaining_ms = (fire_at_ms - now_ms).max(0);
            self.conn
                .execute(
                    "INSERT INTO timers
                        (id, kind, label, state, duration_ms, remaining_ms, target_at_ms,
                         fired_at_ms, snooze_count, source_task_id, is_scheduled,
                         source_recurrence_id, external_uid, created_at_ms, updated_at_ms, deleted_at_ms)
                     VALUES (?1, 'reminder', ?2, 'running', ?3, ?3, ?4, NULL, 0, NULL, 1, NULL, ?5, ?6, ?6, NULL)",
                    params![id, ev.summary, remaining_ms, fire_at_ms, ev.uid, now_ms],
                )
                .map_err(|e| format!("db error inserting calendar reminder: {e}"))?;
            added += 1;
        }

        Ok((added, skipped))
    }

    pub fn pause_timer(&self, id_or_prefix: &str, now_ms: i64) -> Result<TimerRecord, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        if timer.state != TimerState::Running {
            return Err(format!(
                "cannot pause timer {} in state '{}'",
                timer.id,
                timer.state.as_str()
            ));
        }
        let rem = timer
            .target_at_ms
            .map(|t| (t - now_ms).max(0))
            .unwrap_or(timer.remaining_ms.max(0));

        self.conn
            .execute(
                "UPDATE timers
                 SET state = 'paused',
                     remaining_ms = ?1,
                     target_at_ms = NULL,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![rem, now_ms, timer.id],
            )
            .map_err(|e| format!("db error pausing timer: {e}"))?;

        self.resolve_timer(&timer.id)
    }

    pub fn resume_timer(&self, id_or_prefix: &str, now_ms: i64) -> Result<TimerRecord, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        if timer.state != TimerState::Paused {
            return Err(format!(
                "cannot resume timer {} in state '{}'",
                timer.id,
                timer.state.as_str()
            ));
        }
        let target = now_ms + timer.remaining_ms.max(0);
        self.conn
            .execute(
                "UPDATE timers
                 SET state = 'running',
                     target_at_ms = ?1,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![target, now_ms, timer.id],
            )
            .map_err(|e| format!("db error resuming timer: {e}"))?;

        self.resolve_timer(&timer.id)
    }

    pub fn adjust_timer(
        &self,
        id_or_prefix: &str,
        delta_ms: i64,
        now_ms: i64,
    ) -> Result<TimerRecord, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        let new_duration = (timer.duration_ms + delta_ms).max(0);

        match timer.state {
            TimerState::Running => {
                let current_target = timer.target_at_ms.unwrap_or(now_ms + timer.remaining_ms);
                let new_target = current_target + delta_ms;
                let new_rem = (new_target - now_ms).max(0);
                self.conn
                    .execute(
                        "UPDATE timers
                         SET duration_ms = ?1,
                             remaining_ms = ?2,
                             target_at_ms = ?3,
                             updated_at_ms = ?4
                         WHERE id = ?5",
                        params![new_duration, new_rem, new_target, now_ms, timer.id],
                    )
                    .map_err(|e| format!("db error adjusting running timer: {e}"))?;
            }
            TimerState::Paused => {
                let new_rem = (timer.remaining_ms + delta_ms).max(0);
                self.conn
                    .execute(
                        "UPDATE timers
                         SET duration_ms = ?1,
                             remaining_ms = ?2,
                             updated_at_ms = ?3
                         WHERE id = ?4",
                        params![new_duration, new_rem, now_ms, timer.id],
                    )
                    .map_err(|e| format!("db error adjusting paused timer: {e}"))?;
            }
            _ => {
                return Err(format!(
                    "cannot adjust timer {} in state '{}'",
                    timer.id,
                    timer.state.as_str()
                ));
            }
        }

        self.resolve_timer(&timer.id)
    }

    pub fn reset_timer(&self, id_or_prefix: &str, now_ms: i64) -> Result<TimerRecord, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        if timer.duration_ms <= 0 {
            return Err(format!(
                "cannot reset timer {} with zero duration",
                timer.id
            ));
        }

        self.conn
            .execute(
                "UPDATE timers
                 SET state = 'paused',
                     remaining_ms = duration_ms,
                     target_at_ms = NULL,
                     fired_at_ms = NULL,
                     snooze_count = 0,
                     updated_at_ms = ?1
                 WHERE id = ?2",
                params![now_ms, timer.id],
            )
            .map_err(|e| format!("db error resetting timer: {e}"))?;

        self.resolve_timer(&timer.id)
    }

    pub fn snooze_timer(
        &self,
        id_or_prefix: &str,
        duration_ms: i64,
        now_ms: i64,
    ) -> Result<TimerRecord, String> {
        if duration_ms <= 0 {
            return Err("snooze duration must be positive".to_string());
        }
        let timer = self.resolve_timer(id_or_prefix)?;
        if !matches!(
            timer.state,
            TimerState::Fired | TimerState::Running | TimerState::Paused
        ) {
            return Err(format!(
                "cannot snooze timer {} in state '{}'",
                timer.id,
                timer.state.as_str()
            ));
        }

        let target = now_ms + duration_ms;
        self.conn
            .execute(
                "UPDATE timers
                 SET state = 'running',
                     remaining_ms = ?1,
                     target_at_ms = ?2,
                     fired_at_ms = NULL,
                     snooze_count = snooze_count + 1,
                     updated_at_ms = ?3
                 WHERE id = ?4",
                params![duration_ms, target, now_ms, timer.id],
            )
            .map_err(|e| format!("db error snoozing timer: {e}"))?;

        self.resolve_timer(&timer.id)
    }

    pub fn dismiss_timer(&self, id_or_prefix: &str, now_ms: i64) -> Result<TimerRecord, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        self.conn
            .execute(
                "UPDATE timers
                 SET state = 'dismissed',
                     remaining_ms = 0,
                     target_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE id = ?2",
                params![now_ms, timer.id],
            )
            .map_err(|e| format!("db error dismissing timer: {e}"))?;

        self.resolve_timer(&timer.id)
    }

    pub fn delete_timer(&self, id_or_prefix: &str, now_ms: i64) -> Result<String, String> {
        let timer = self.resolve_timer(id_or_prefix)?;
        self.conn
            .execute(
                "UPDATE timers
                 SET state = CASE WHEN state IN ('dismissed', 'cancelled') THEN state ELSE 'cancelled' END,
                     target_at_ms = NULL,
                     deleted_at_ms = ?1,
                     updated_at_ms = ?1
                 WHERE id = ?2",
                params![now_ms, timer.id],
            )
            .map_err(|e| format!("db error soft-deleting timer: {e}"))?;
        Ok(timer.id)
    }

    // -------------------------------------------------------------------------
    // Pomodoro Engine
    // -------------------------------------------------------------------------

    fn row_to_pomo_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<PomodoroProfile> {
        Ok(PomodoroProfile {
            id: row.get(0)?,
            name: row.get(1)?,
            focus_sec: row.get(2)?,
            short_break_sec: row.get(3)?,
            long_break_sec: row.get(4)?,
            cycles_before_long: row.get(5)?,
            auto_start_focus: row.get::<_, i64>(6)? != 0,
            auto_start_break: row.get::<_, i64>(7)? != 0,
            is_builtin: row.get::<_, i64>(8)? != 0,
            updated_at_ms: row.get(9)?,
        })
    }

    fn row_to_pomo_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<PomodoroStateRecord> {
        let phase_s: String = row.get(1)?;
        let status_s: String = row.get(2)?;
        let mode_s: String = row.get(8)?;
        let phase = PomodoroPhase::from_str(&phase_s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?;
        let status = PomodoroStatus::from_str(&status_s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            )
        })?;
        let mode = PomodoroMode::from_str(&mode_s).unwrap_or(PomodoroMode::Classic);
        Ok(PomodoroStateRecord {
            profile_id: row.get(0)?,
            phase,
            status,
            cycle_index: row.get(3)?,
            remaining_ms: row.get(4)?,
            target_at_ms: row.get(5)?,
            linked_task_id: row.get(6)?,
            updated_at_ms: row.get(7)?,
            mode,
            prog_chunk_sec: row.get(9)?,
            prog_max_sec: row.get(10)?,
            prog_elapsed_sec: row.get(11)?,
            prog_prompt: row.get(12)?,
        })
    }

    pub fn list_pomodoro_profiles(&self) -> Result<Vec<PomodoroProfile>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                        auto_start_focus, auto_start_break, is_builtin, updated_at_ms
                 FROM pomodoro_profiles
                 WHERE deleted_at_ms IS NULL
                 ORDER BY is_builtin DESC, focus_sec ASC, name ASC",
            )
            .map_err(|e| format!("db error preparing list_pomodoro_profiles: {e}"))?;

        let rows = stmt
            .query_map([], Self::row_to_pomo_profile)
            .map_err(|e| format!("db error listing pomodoro profiles: {e}"))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("db error decoding pomodoro profile: {e}"))?);
        }
        Ok(out)
    }

    pub fn resolve_pomodoro_profile(&self, name_or_id: &str) -> Result<PomodoroProfile, String> {
        let trimmed = name_or_id.trim();
        self.conn
            .query_row(
                "SELECT id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                        auto_start_focus, auto_start_break, is_builtin, updated_at_ms
                 FROM pomodoro_profiles
                 WHERE (name = ?1 OR id = ?1) AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_pomo_profile,
            )
            .optional()
            .map_err(|e| format!("db error looking up pomodoro profile: {e}"))?
            .ok_or_else(|| format!("pomodoro profile not found: {trimmed}"))
    }

    pub fn upsert_pomodoro_profile(
        &self,
        name: &str,
        focus_sec: i64,
        short_break_sec: i64,
        long_break_sec: i64,
        cycles_before_long: i64,
        auto_start_focus: bool,
        auto_start_break: bool,
        now_ms: i64,
    ) -> Result<PomodoroProfile, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("profile name cannot be empty".to_string());
        }
        if focus_sec <= 0 || short_break_sec <= 0 || long_break_sec <= 0 || cycles_before_long <= 0 {
            return Err("pomodoro profile durations and cycles must be positive".to_string());
        }

        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM pomodoro_profiles WHERE name = ?1",
                params![trimmed],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("db error checking profile: {e}"))?;

        if let Some(id) = existing {
            self.conn
                .execute(
                    "UPDATE pomodoro_profiles
                     SET focus_sec = ?1,
                         short_break_sec = ?2,
                         long_break_sec = ?3,
                         cycles_before_long = ?4,
                         auto_start_focus = ?5,
                         auto_start_break = ?6,
                         updated_at_ms = ?7,
                         deleted_at_ms = NULL
                     WHERE id = ?8",
                    params![
                        focus_sec,
                        short_break_sec,
                        long_break_sec,
                        cycles_before_long,
                        auto_start_focus as i64,
                        auto_start_break as i64,
                        now_ms,
                        id
                    ],
                )
                .map_err(|e| format!("db error updating pomodoro profile: {e}"))?;
        } else {
            let id = Uuid::now_v7().to_string();
            self.conn
                .execute(
                    "INSERT INTO pomodoro_profiles
                        (id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                         auto_start_focus, auto_start_break, is_builtin, updated_at_ms, deleted_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, NULL)",
                    params![
                        id,
                        trimmed,
                        focus_sec,
                        short_break_sec,
                        long_break_sec,
                        cycles_before_long,
                        auto_start_focus as i64,
                        auto_start_break as i64,
                        now_ms
                    ],
                )
                .map_err(|e| format!("db error creating pomodoro profile: {e}"))?;
        }

        self.resolve_pomodoro_profile(trimmed)
    }

    pub fn find_or_create_cadence_profile(
        &self,
        focus_min: u32,
        break_min: u32,
        now_ms: i64,
    ) -> Result<PomodoroProfile, String> {
        let focus_sec = (focus_min as i64) * 60;
        let short_break_sec = (break_min as i64) * 60;

        if let Some(matched) = self
            .conn
            .query_row(
                "SELECT id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                        auto_start_focus, auto_start_break, is_builtin, updated_at_ms
                 FROM pomodoro_profiles
                 WHERE focus_sec = ?1 AND short_break_sec = ?2 AND deleted_at_ms IS NULL
                 ORDER BY is_builtin DESC LIMIT 1",
                params![focus_sec, short_break_sec],
                Self::row_to_pomo_profile,
            )
            .optional()
            .map_err(|e| format!("db error matching pomodoro cadence: {e}"))?
        {
            return Ok(matched);
        }

        let name = format!("custom-{focus_min}-{break_min}");
        let long_break_sec = (short_break_sec * 3).min(60 * 60);
        self.upsert_pomodoro_profile(
            &name,
            focus_sec,
            short_break_sec,
            long_break_sec,
            4,
            false,
            false,
            now_ms,
        )
    }

    pub fn get_pomodoro_state(&self) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let state = self
            .conn
            .query_row(
                "SELECT profile_id, phase, status, cycle_index, remaining_ms,
                        target_at_ms, linked_task_id, updated_at_ms,
                        mode, prog_chunk_sec, prog_max_sec, prog_elapsed_sec, prog_prompt
                 FROM pomodoro_state WHERE id = 1",
                [],
                Self::row_to_pomo_state,
            )
            .map_err(|e| format!("db error loading pomodoro_state: {e}"))?;

        let profile = self.resolve_pomodoro_profile(&state.profile_id)?;
        Ok((state, profile))
    }

    pub fn pomo_configure(
        &self,
        patch: PomodoroConfigPatch,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, mut profile) = self.get_pomodoro_state()?;

        let mut profile_dirty = false;
        if let Some(f) = patch.focus_sec {
            let clamped = f.clamp(60, 180 * 60);
            profile.focus_sec = clamped;
            profile_dirty = true;
        }
        if let Some(sb) = patch.short_break_sec {
            let clamped = sb.clamp(60, 60 * 60);
            profile.short_break_sec = clamped;
            profile_dirty = true;
        }
        if let Some(lb) = patch.long_break_sec {
            let clamped = lb.clamp(60, 90 * 60);
            profile.long_break_sec = clamped;
            profile_dirty = true;
        }

        if profile_dirty {
            self.conn
                .execute(
                    "UPDATE pomodoro_profiles
                     SET focus_sec = ?1, short_break_sec = ?2, long_break_sec = ?3, updated_at_ms = ?4
                     WHERE id = ?5",
                    params![
                        profile.focus_sec,
                        profile.short_break_sec,
                        profile.long_break_sec,
                        now_ms,
                        profile.id
                    ],
                )
                .map_err(|e| format!("db error updating pomodoro durations: {e}"))?;
        }

        let new_mode = patch.mode.unwrap_or(state.mode);
        let new_chunk = patch
            .prog_chunk_sec
            .map(|v| v.clamp(60, 60 * 60))
            .unwrap_or(state.prog_chunk_sec);
        let new_max = patch
            .prog_max_sec
            .map(|v| v.clamp(new_chunk, 180 * 60))
            .unwrap_or(state.prog_max_sec.max(new_chunk));

        let switching_mode = patch.mode.is_some() && new_mode != state.mode;
        let idle_rem_ms = match new_mode {
            PomodoroMode::Classic => profile.focus_sec * 1000,
            PomodoroMode::Progressive => new_chunk * 1000,
        };

        if state.status == PomodoroStatus::Idle || switching_mode {
            self.conn
                .execute(
                    "UPDATE pomodoro_state
                     SET mode = ?1,
                         prog_chunk_sec = ?2,
                         prog_max_sec = ?3,
                         prog_elapsed_sec = 0,
                         prog_prompt = '',
                         phase = 'idle',
                         status = 'idle',
                         cycle_index = 0,
                         remaining_ms = ?4,
                         target_at_ms = NULL,
                         updated_at_ms = ?5
                     WHERE id = 1",
                    params![new_mode.as_str(), new_chunk, new_max, idle_rem_ms, now_ms],
                )
                .map_err(|e| format!("db error configuring idle pomodoro: {e}"))?;
        } else {
            self.conn
                .execute(
                    "UPDATE pomodoro_state
                     SET mode = ?1,
                         prog_chunk_sec = ?2,
                         prog_max_sec = ?3,
                         updated_at_ms = ?4
                     WHERE id = 1",
                    params![new_mode.as_str(), new_chunk, new_max, now_ms],
                )
                .map_err(|e| format!("db error configuring active pomodoro: {e}"))?;
        }

        self.get_pomodoro_state()
    }

    pub fn pomodoro_today_stats(&self, day_start_ms: i64) -> Result<PomodoroTodayStats, String> {
        self.conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(duration_sec), 0)
                 FROM pomodoro_sessions
                 WHERE started_at_ms >= ?1 AND phase = 'focus' AND completed = 1",
                params![day_start_ms],
                |row| {
                    Ok(PomodoroTodayStats {
                        completed_focus_today: row.get(0)?,
                        focus_seconds_today: row.get(1)?,
                    })
                },
            )
            .map_err(|e| format!("db error querying pomodoro today stats: {e}"))
    }

    pub fn pomo_set_profile(
        &self,
        name_or_id: &str,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let profile = self.resolve_pomodoro_profile(name_or_id)?;
        let (state, _) = self.get_pomodoro_state()?;

        if state.status == PomodoroStatus::Idle {
            self.conn
                .execute(
                    "UPDATE pomodoro_state
                     SET profile_id = ?1,
                         remaining_ms = ?2,
                         updated_at_ms = ?3
                     WHERE id = 1",
                    params![profile.id, profile.focus_sec * 1000, now_ms],
                )
                .map_err(|e| format!("db error switching pomodoro profile: {e}"))?;
        } else {
            self.conn
                .execute(
                    "UPDATE pomodoro_state
                     SET profile_id = ?1,
                         phase = 'idle',
                         status = 'idle',
                         cycle_index = 0,
                         remaining_ms = ?2,
                         target_at_ms = NULL,
                         updated_at_ms = ?3
                     WHERE id = 1",
                    params![profile.id, profile.focus_sec * 1000, now_ms],
                )
                .map_err(|e| format!("db error switching active pomodoro profile: {e}"))?;
        }

        self.get_pomodoro_state()
    }

    pub fn pomo_start(
        &self,
        profile_opt: Option<&str>,
        task_id_opt: Option<&str>,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (mut state, mut profile) = self.get_pomodoro_state()?;
        let mut force_restart = false;

        if let Some(p_name) = profile_opt {
            let new_profile = self.resolve_pomodoro_profile(p_name)?;
            if new_profile.id != profile.id {
                force_restart = true;
            }
            profile = new_profile;
        }

        let linked_task_id = match task_id_opt {
            Some(tid) if !tid.trim().is_empty() => {
                let task = self.resolve_task(tid)?;
                Some(task.id)
            }
            _ => state.linked_task_id.clone(),
        };

        if force_restart || state.status == PomodoroStatus::Idle || state.phase == PomodoroPhase::Idle
        {
            let dur = match state.mode {
                PomodoroMode::Progressive => state.prog_chunk_sec.max(1) * 1000,
                PomodoroMode::Classic => profile.phase_duration_ms(PomodoroPhase::Focus),
            };
            state.profile_id = profile.id.clone();
            state.phase = PomodoroPhase::Focus;
            state.status = PomodoroStatus::Running;
            state.cycle_index = 1;
            state.remaining_ms = dur;
            state.target_at_ms = Some(now_ms + dur);
            state.prog_elapsed_sec = 0;
            state.prog_prompt.clear();
        } else if state.status == PomodoroStatus::Paused
            || state.status == PomodoroStatus::AwaitingNext
        {
            let rem = if state.remaining_ms > 0 {
                state.remaining_ms
            } else if state.mode == PomodoroMode::Progressive && state.phase == PomodoroPhase::Focus {
                state.prog_chunk_sec.max(1) * 1000
            } else {
                profile.phase_duration_ms(state.phase)
            };
            state.status = PomodoroStatus::Running;
            state.remaining_ms = rem;
            state.target_at_ms = Some(now_ms + rem);
            state.prog_prompt.clear();
        }

        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET profile_id = ?1,
                     phase = ?2,
                     status = ?3,
                     cycle_index = ?4,
                     remaining_ms = ?5,
                     target_at_ms = ?6,
                     linked_task_id = ?7,
                     prog_elapsed_sec = ?8,
                     prog_prompt = ?9,
                     updated_at_ms = ?10
                 WHERE id = 1",
                params![
                    profile.id,
                    state.phase.as_str(),
                    state.status.as_str(),
                    state.cycle_index,
                    state.remaining_ms,
                    state.target_at_ms,
                    linked_task_id,
                    state.prog_elapsed_sec,
                    state.prog_prompt,
                    now_ms
                ],
            )
            .map_err(|e| format!("db error starting pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    /// Extend a Progressive Pomodoro focus streak by another `prog_chunk_sec` (including cap overrides).
    pub fn pomo_extend(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, _) = self.get_pomodoro_state()?;
        if state.mode != PomodoroMode::Progressive {
            return Err("pomo.extend is only valid in progressive mode".to_string());
        }
        let dur = state.prog_chunk_sec.max(60) * 1000;
        let next_cycle = state.cycle_index.max(1);
        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET phase = 'focus',
                     status = 'running',
                     cycle_index = ?1,
                     remaining_ms = ?2,
                     target_at_ms = ?3,
                     prog_prompt = '',
                     updated_at_ms = ?4
                 WHERE id = 1",
                params![next_cycle, dur, now_ms + dur, now_ms],
            )
            .map_err(|e| format!("db error extending progressive pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    /// Transition immediately into a break (used from Progressive checkpoints or during focus).
    pub fn pomo_take_break(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, profile) = self.get_pomodoro_state()?;
        let break_phase = if state.cycle_index >= profile.cycles_before_long.max(1) {
            PomodoroPhase::LongBreak
        } else {
            PomodoroPhase::ShortBreak
        };
        let dur = profile.phase_duration_ms(break_phase);
        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET phase = ?1,
                     status = 'running',
                     remaining_ms = ?2,
                     target_at_ms = ?3,
                     prog_elapsed_sec = 0,
                     prog_prompt = '',
                     updated_at_ms = ?4
                 WHERE id = 1",
                params![break_phase.as_str(), dur, now_ms + dur, now_ms],
            )
            .map_err(|e| format!("db error starting pomodoro break: {e}"))?;

        self.get_pomodoro_state()
    }

    pub fn pomo_pause(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, _) = self.get_pomodoro_state()?;
        if state.status != PomodoroStatus::Running {
            return Err(format!(
                "cannot pause pomodoro in status '{}'",
                state.status.as_str()
            ));
        }
        let rem = state.live_remaining_ms(now_ms);
        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET status = 'paused',
                     remaining_ms = ?1,
                     target_at_ms = NULL,
                     updated_at_ms = ?2
                 WHERE id = 1",
                params![rem, now_ms],
            )
            .map_err(|e| format!("db error pausing pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    pub fn pomo_resume(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, _) = self.get_pomodoro_state()?;
        if state.status != PomodoroStatus::Paused {
            return Err(format!(
                "cannot resume pomodoro in status '{}'",
                state.status.as_str()
            ));
        }
        let target = now_ms + state.remaining_ms.max(0);
        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET status = 'running',
                     target_at_ms = ?1,
                     updated_at_ms = ?2
                 WHERE id = 1",
                params![target, now_ms],
            )
            .map_err(|e| format!("db error resuming pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    fn compute_next_phase(
        current_phase: PomodoroPhase,
        cycle_index: i64,
        cycles_before_long: i64,
    ) -> (PomodoroPhase, i64) {
        match current_phase {
            PomodoroPhase::Idle => (PomodoroPhase::Focus, 1),
            PomodoroPhase::Focus => {
                if cycle_index >= cycles_before_long.max(1) {
                    (PomodoroPhase::LongBreak, cycle_index)
                } else {
                    (PomodoroPhase::ShortBreak, cycle_index)
                }
            }
            PomodoroPhase::ShortBreak => (PomodoroPhase::Focus, cycle_index + 1),
            PomodoroPhase::LongBreak => (PomodoroPhase::Focus, 1),
        }
    }

    pub fn pomo_skip(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, profile) = self.get_pomodoro_state()?;
        if state.status == PomodoroStatus::Idle {
            return Err("cannot skip pomodoro while idle".to_string());
        }

        let (next_phase, next_cycle) =
            Self::compute_next_phase(state.phase, state.cycle_index, profile.cycles_before_long);
        let next_dur = profile.phase_duration_ms(next_phase);
        let auto_start = match next_phase {
            PomodoroPhase::Focus => profile.auto_start_focus,
            PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => profile.auto_start_break,
            PomodoroPhase::Idle => false,
        };
        let (next_status, next_target) = if auto_start {
            (PomodoroStatus::Running, Some(now_ms + next_dur))
        } else {
            (PomodoroStatus::AwaitingNext, None)
        };

        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET phase = ?1,
                     status = ?2,
                     cycle_index = ?3,
                     remaining_ms = ?4,
                     target_at_ms = ?5,
                     updated_at_ms = ?6
                 WHERE id = 1",
                params![
                    next_phase.as_str(),
                    next_status.as_str(),
                    next_cycle,
                    next_dur,
                    next_target,
                    now_ms
                ],
            )
            .map_err(|e| format!("db error skipping pomodoro phase: {e}"))?;

        self.get_pomodoro_state()
    }

    pub fn pomo_stop(
        &self,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let (state, profile) = self.get_pomodoro_state()?;
        let dur = match state.mode {
            PomodoroMode::Progressive => state.prog_chunk_sec.max(1) * 1000,
            PomodoroMode::Classic => profile.phase_duration_ms(PomodoroPhase::Focus),
        };
        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET phase = 'idle',
                     status = 'idle',
                     cycle_index = 0,
                     remaining_ms = ?1,
                     target_at_ms = NULL,
                     prog_elapsed_sec = 0,
                     prog_prompt = '',
                     updated_at_ms = ?2
                 WHERE id = 1",
                params![dur, now_ms],
            )
            .map_err(|e| format!("db error stopping pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    pub fn pomo_link_task(
        &self,
        task_id_opt: Option<&str>,
        now_ms: i64,
    ) -> Result<(PomodoroStateRecord, PomodoroProfile), String> {
        let resolved_id = match task_id_opt {
            Some(tid) if !tid.trim().is_empty() && tid.trim() != "none" => {
                let task = self.resolve_task(tid)?;
                Some(task.id)
            }
            _ => None,
        };

        self.conn
            .execute(
                "UPDATE pomodoro_state
                 SET linked_task_id = ?1,
                     updated_at_ms = ?2
                 WHERE id = 1",
                params![resolved_id, now_ms],
            )
            .map_err(|e| format!("db error linking task to pomodoro: {e}"))?;

        self.get_pomodoro_state()
    }

    /// Complete the running Pomodoro phase if `target_at_ms <= now_ms`.
    /// Logs a completed `pomodoro_sessions` row, increments linked task `completed_pomos` on focus,
    /// and transitions `pomodoro_state` to the next phase in a single transaction.
    pub fn fire_due_pomodoro(&mut self, now_ms: i64) -> Result<Option<PomodoroFiredInfo>, String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("failed to start fire_due_pomodoro tx: {e}"))?;

        let state = tx
            .query_row(
                "SELECT profile_id, phase, status, cycle_index, remaining_ms,
                        target_at_ms, linked_task_id, updated_at_ms,
                        mode, prog_chunk_sec, prog_max_sec, prog_elapsed_sec, prog_prompt
                 FROM pomodoro_state WHERE id = 1",
                [],
                Self::row_to_pomo_state,
            )
            .map_err(|e| format!("failed to read pomodoro_state: {e}"))?;

        if state.status != PomodoroStatus::Running {
            return Ok(None);
        }
        let target_at_ms = match state.target_at_ms {
            Some(t) if t <= now_ms => t,
            _ => return Ok(None),
        };

        let profile = tx
            .query_row(
                "SELECT id, name, focus_sec, short_break_sec, long_break_sec, cycles_before_long,
                        auto_start_focus, auto_start_break, is_builtin, updated_at_ms
                 FROM pomodoro_profiles WHERE id = ?1",
                params![state.profile_id],
                Self::row_to_pomo_profile,
            )
            .map_err(|e| format!("failed to read pomodoro_profile: {e}"))?;

        let completed_phase = match state.phase {
            PomodoroPhase::Idle => PomodoroPhase::Focus,
            other => other,
        };
        let duration_ms = if state.mode == PomodoroMode::Progressive
            && completed_phase == PomodoroPhase::Focus
        {
            state.prog_chunk_sec.max(1) * 1000
        } else {
            profile.phase_duration_ms(completed_phase)
        };
        let duration_sec = duration_ms / 1000;
        let started_at_ms = (target_at_ms - duration_ms).max(0);

        let session_id = Uuid::now_v7().to_string();
        tx.execute(
            "INSERT INTO pomodoro_sessions
                (id, profile_id, phase, linked_task_id, started_at_ms, ended_at_ms, duration_sec, completed, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8)",
            params![
                session_id,
                profile.id,
                completed_phase.as_str(),
                state.linked_task_id,
                started_at_ms,
                target_at_ms,
                duration_sec,
                now_ms
            ],
        )
        .map_err(|e| format!("failed to insert pomodoro_session: {e}"))?;

        let mut linked_task_title: Option<String> = None;
        if let Some(ref tid) = state.linked_task_id {
            if completed_phase == PomodoroPhase::Focus {
                tx.execute(
                    "UPDATE tasks
                     SET completed_pomos = completed_pomos + 1,
                         updated_at_ms = ?1
                     WHERE id = ?2 AND deleted_at_ms IS NULL",
                    params![now_ms, tid],
                )
                .map_err(|e| format!("failed to increment task completed_pomos: {e}"))?;
            }
            linked_task_title = tx
                .query_row(
                    "SELECT title FROM tasks WHERE id = ?1 AND deleted_at_ms IS NULL",
                    params![tid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| format!("failed to lookup linked task title: {e}"))?;
        }

        let (next_phase, next_status, next_cycle, next_dur, next_target, new_elapsed, prog_prompt) =
            if state.mode == PomodoroMode::Progressive && completed_phase == PomodoroPhase::Focus {
                let elapsed = state.prog_elapsed_sec + duration_sec;
                let prompt = if elapsed >= state.prog_max_sec {
                    "cap_reached".to_string()
                } else {
                    "extend".to_string()
                };
                (
                    PomodoroPhase::Focus,
                    PomodoroStatus::AwaitingNext,
                    state.cycle_index.max(1),
                    state.prog_chunk_sec.max(1) * 1000,
                    None,
                    elapsed,
                    prompt,
                )
            } else {
                let (np, nc) = Self::compute_next_phase(
                    completed_phase,
                    state.cycle_index.max(1),
                    profile.cycles_before_long,
                );
                let nd = if state.mode == PomodoroMode::Progressive && np == PomodoroPhase::Focus {
                    state.prog_chunk_sec.max(1) * 1000
                } else {
                    profile.phase_duration_ms(np)
                };
                let auto_start = match np {
                    PomodoroPhase::Focus => profile.auto_start_focus,
                    PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => {
                        profile.auto_start_break
                    }
                    PomodoroPhase::Idle => false,
                };
                let (ns, nt) = if auto_start {
                    (PomodoroStatus::Running, Some(now_ms + nd))
                } else {
                    (PomodoroStatus::AwaitingNext, None)
                };
                (np, ns, nc, nd, nt, 0_i64, String::new())
            };

        tx.execute(
            "UPDATE pomodoro_state
             SET phase = ?1,
                 status = ?2,
                 cycle_index = ?3,
                 remaining_ms = ?4,
                 target_at_ms = ?5,
                 prog_elapsed_sec = ?6,
                 prog_prompt = ?7,
                 updated_at_ms = ?8
             WHERE id = 1",
            params![
                next_phase.as_str(),
                next_status.as_str(),
                next_cycle,
                next_dur,
                next_target,
                new_elapsed,
                prog_prompt,
                now_ms
            ],
        )
        .map_err(|e| format!("failed to advance pomodoro_state: {e}"))?;

        tx.commit()
            .map_err(|e| format!("failed to commit fire_due_pomodoro tx: {e}"))?;

        let opt_prompt = if prog_prompt.is_empty() {
            None
        } else {
            Some(prog_prompt)
        };

        Ok(Some(PomodoroFiredInfo {
            completed_phase,
            next_phase,
            next_status,
            profile_name: profile.name,
            linked_task_id: state.linked_task_id,
            linked_task_title,
            fired_at_ms: target_at_ms,
            cycle_index: state.cycle_index.max(1),
            mode: state.mode,
            prog_prompt: opt_prompt,
            prog_elapsed_sec: new_elapsed,
            prog_max_sec: state.prog_max_sec,
            prog_chunk_sec: state.prog_chunk_sec,
        }))
    }

    // -------------------------------------------------------------------------
    // Todo Lists & Tasks
    // -------------------------------------------------------------------------

    fn row_to_list(row: &rusqlite::Row<'_>) -> rusqlite::Result<TodoListRecord> {
        Ok(TodoListRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            slug: row.get(2)?,
            sort_order: row.get(3)?,
            archived: row.get::<_, i64>(4)? != 0,
            created_at_ms: row.get(5)?,
            updated_at_ms: row.get(6)?,
        })
    }

    fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
        Ok(TaskRecord {
            id: row.get(0)?,
            list_id: row.get(1)?,
            parent_id: row.get(2)?,
            title: row.get(3)?,
            notes: row.get(4)?,
            completed: row.get::<_, i64>(5)? != 0,
            completed_at_ms: row.get(6)?,
            archived: row.get::<_, i64>(7)? != 0,
            priority: row.get(8)?,
            due_at_ms: row.get(9)?,
            due_has_time: row.get::<_, i64>(10)? != 0,
            estimated_pomos: row.get(11)?,
            completed_pomos: row.get(12)?,
            sort_order: row.get(13)?,
            created_at_ms: row.get(14)?,
            updated_at_ms: row.get(15)?,
        })
    }

    pub fn list_todo_lists(&self) -> Result<Vec<TodoListRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, slug, sort_order, archived, created_at_ms, updated_at_ms
                 FROM todo_lists
                 WHERE deleted_at_ms IS NULL AND archived = 0
                 ORDER BY sort_order ASC, created_at_ms ASC",
            )
            .map_err(|e| format!("db error preparing list_todo_lists: {e}"))?;

        let rows = stmt
            .query_map([], Self::row_to_list)
            .map_err(|e| format!("db error listing todo_lists: {e}"))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("db error decoding todo_list: {e}"))?);
        }
        Ok(out)
    }

    pub fn resolve_todo_list(&self, id_or_slug: &str) -> Result<TodoListRecord, String> {
        let trimmed = id_or_slug.trim();
        if trimmed.is_empty() {
            return Err("list id or slug is required".to_string());
        }
        self.conn
            .query_row(
                "SELECT id, name, slug, sort_order, archived, created_at_ms, updated_at_ms
                 FROM todo_lists
                 WHERE (id = ?1 OR slug = ?1) AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_list,
            )
            .optional()
            .map_err(|e| format!("db error looking up todo_list: {e}"))?
            .ok_or_else(|| format!("todo list not found: {trimmed}"))
    }

    pub fn add_todo_list(
        &self,
        name: &str,
        slug_opt: Option<&str>,
        now_ms: i64,
    ) -> Result<TodoListRecord, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("list name cannot be empty".to_string());
        }
        let slug = slug_opt
            .map(|s| slugify(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify(name));
        if slug.is_empty() {
            return Err("could not derive valid slug from list name".to_string());
        }

        let max_order: f64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM todo_lists WHERE deleted_at_ms IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0.0);

        let id = Uuid::now_v7().to_string();
        self.conn
            .execute(
                "INSERT INTO todo_lists
                    (id, name, slug, sort_order, archived, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5, NULL)",
                params![id, name, slug, max_order + 1.0, now_ms],
            )
            .map_err(|e| format!("db error creating todo list: {e}"))?;

        self.resolve_todo_list(&id)
    }

    pub fn rename_todo_list(
        &self,
        id_or_slug: &str,
        new_name: &str,
        now_ms: i64,
    ) -> Result<TodoListRecord, String> {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return Err("list name cannot be empty".to_string());
        }
        let list = self.resolve_todo_list(id_or_slug)?;
        self.conn
            .execute(
                "UPDATE todo_lists SET name = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![new_name, now_ms, list.id],
            )
            .map_err(|e| format!("db error renaming todo list: {e}"))?;
        self.resolve_todo_list(&list.id)
    }

    pub fn delete_todo_list(&self, id_or_slug: &str, now_ms: i64) -> Result<String, String> {
        let list = self.resolve_todo_list(id_or_slug)?;
        if list.slug == "inbox" {
            return Err("cannot delete built-in 'inbox' list".to_string());
        }
        self.conn
            .execute(
                "UPDATE todo_lists SET deleted_at_ms = ?1, updated_at_ms = ?1 WHERE id = ?2",
                params![now_ms, list.id],
            )
            .map_err(|e| format!("db error soft-deleting todo list: {e}"))?;
        self.conn
            .execute(
                "UPDATE tasks SET deleted_at_ms = ?1, updated_at_ms = ?1
                 WHERE list_id = ?2 AND deleted_at_ms IS NULL",
                params![now_ms, list.id],
            )
            .map_err(|e| format!("db error soft-deleting tasks in list: {e}"))?;
        Ok(list.id)
    }

    pub fn resolve_task(&self, id_or_prefix: &str) -> Result<TaskRecord, String> {
        let trimmed = id_or_prefix.trim();
        if trimmed.is_empty() {
            return Err("task id is required".to_string());
        }
        if let Some(exact) = self
            .conn
            .query_row(
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE id = ?1 AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_task,
            )
            .optional()
            .map_err(|e| format!("db error looking up task: {e}"))?
        {
            return Ok(exact);
        }

        let pattern = format!("{trimmed}%");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE id LIKE ?1 AND deleted_at_ms IS NULL
                 LIMIT 2",
            )
            .map_err(|e| format!("db error preparing task prefix lookup: {e}"))?;

        let mut rows = stmt
            .query_map(params![pattern], Self::row_to_task)
            .map_err(|e| format!("db error querying task prefix: {e}"))?;

        let first = match rows.next() {
            Some(r) => r.map_err(|e| format!("db error reading task row: {e}"))?,
            None => return Err(format!("task not found: {trimmed}")),
        };
        if rows.next().is_some() {
            return Err(format!("ambiguous task id prefix: {trimmed}"));
        }
        Ok(first)
    }

    pub fn list_tasks(
        &self,
        list_id_or_slug: Option<&str>,
        include_completed: bool,
    ) -> Result<Vec<TaskRecord>, String> {
        let filter_list_id = match list_id_or_slug {
            Some(s) if !s.trim().is_empty() => Some(self.resolve_todo_list(s)?.id),
            _ => None,
        };

        let mut out = Vec::new();
        if let Some(lid) = filter_list_id {
            let sql = if include_completed {
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE list_id = ?1 AND deleted_at_ms IS NULL AND archived = 0
                 ORDER BY completed ASC, priority DESC, sort_order ASC, created_at_ms ASC"
            } else {
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE list_id = ?1 AND completed = 0 AND deleted_at_ms IS NULL AND archived = 0
                 ORDER BY priority DESC, sort_order ASC, created_at_ms ASC"
            };
            let mut stmt = self
                .conn
                .prepare(sql)
                .map_err(|e| format!("db error preparing list_tasks: {e}"))?;
            let rows = stmt
                .query_map(params![lid], Self::row_to_task)
                .map_err(|e| format!("db error listing tasks: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("db error decoding task: {e}"))?);
            }
        } else {
            let sql = if include_completed {
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE deleted_at_ms IS NULL AND archived = 0
                 ORDER BY list_id ASC, completed ASC, priority DESC, sort_order ASC, created_at_ms ASC"
            } else {
                "SELECT id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                        priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                        sort_order, created_at_ms, updated_at_ms
                 FROM tasks
                 WHERE completed = 0 AND deleted_at_ms IS NULL AND archived = 0
                 ORDER BY list_id ASC, priority DESC, sort_order ASC, created_at_ms ASC"
            };
            let mut stmt = self
                .conn
                .prepare(sql)
                .map_err(|e| format!("db error preparing list_tasks: {e}"))?;
            let rows = stmt
                .query_map([], Self::row_to_task)
                .map_err(|e| format!("db error listing tasks: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("db error decoding task: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn add_task(&self, input: NewTaskInput, now_ms: i64) -> Result<TaskRecord, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("task title cannot be empty".to_string());
        }
        if !(0..=3).contains(&input.priority) {
            return Err("task priority must be between 0 and 3".to_string());
        }

        let list = match input.list_id_or_slug.as_deref() {
            Some(s) if !s.trim().is_empty() => self.resolve_todo_list(s)?,
            _ => self.resolve_todo_list("inbox")?,
        };

        let parent_id = match input.parent_id.as_deref() {
            Some(pid) if !pid.trim().is_empty() => Some(self.resolve_task(pid)?.id),
            _ => None,
        };

        let max_order: f64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM tasks
                 WHERE list_id = ?1 AND deleted_at_ms IS NULL",
                params![list.id],
                |r| r.get(0),
            )
            .unwrap_or(0.0);

        let id = Uuid::now_v7().to_string();
        self.conn
            .execute(
                "INSERT INTO tasks
                    (id, list_id, parent_id, title, notes, completed, completed_at_ms, archived,
                     priority, due_at_ms, due_has_time, estimated_pomos, completed_pomos,
                     sort_order, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, NULL, 0, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?11, NULL)",
                params![
                    id,
                    list.id,
                    parent_id,
                    title,
                    input.notes,
                    input.priority,
                    input.due_at_ms,
                    input.due_has_time as i64,
                    input.estimated_pomos.max(0),
                    max_order + 1.0,
                    now_ms
                ],
            )
            .map_err(|e| format!("db error inserting task: {e}"))?;

        self.resolve_task(&id)
    }

    pub fn update_task(
        &self,
        id_or_prefix: &str,
        patch: TaskPatch,
        now_ms: i64,
    ) -> Result<TaskRecord, String> {
        let mut task = self.resolve_task(id_or_prefix)?;

        if let Some(t) = patch.title {
            let t = t.trim();
            if t.is_empty() {
                return Err("task title cannot be empty".to_string());
            }
            task.title = t.to_string();
        }
        if let Some(n) = patch.notes {
            task.notes = n;
        }
        if let Some(p) = patch.priority {
            if !(0..=3).contains(&p) {
                return Err("task priority must be between 0 and 3".to_string());
            }
            task.priority = p;
        }
        if let Some(due) = patch.due_at_ms {
            task.due_at_ms = due;
        }
        if let Some(has_time) = patch.due_has_time {
            task.due_has_time = has_time;
        }
        if let Some(est) = patch.estimated_pomos {
            task.estimated_pomos = est.max(0);
        }
        if let Some(order) = patch.sort_order {
            task.sort_order = order;
        }
        if let Some(lid_or_slug) = patch.list_id_or_slug {
            task.list_id = self.resolve_todo_list(&lid_or_slug)?.id;
        }
        if let Some(arch) = patch.archived {
            task.archived = arch;
        }

        self.conn
            .execute(
                "UPDATE tasks
                 SET list_id = ?1,
                     title = ?2,
                     notes = ?3,
                     archived = ?4,
                     priority = ?5,
                     due_at_ms = ?6,
                     due_has_time = ?7,
                     estimated_pomos = ?8,
                     sort_order = ?9,
                     updated_at_ms = ?10
                 WHERE id = ?11",
                params![
                    task.list_id,
                    task.title,
                    task.notes,
                    task.archived as i64,
                    task.priority,
                    task.due_at_ms,
                    task.due_has_time as i64,
                    task.estimated_pomos,
                    task.sort_order,
                    now_ms,
                    task.id
                ],
            )
            .map_err(|e| format!("db error updating task: {e}"))?;

        self.resolve_task(&task.id)
    }

    pub fn toggle_task(
        &self,
        id_or_prefix: &str,
        completed_opt: Option<bool>,
        now_ms: i64,
    ) -> Result<TaskRecord, String> {
        let task = self.resolve_task(id_or_prefix)?;
        let new_completed = completed_opt.unwrap_or(!task.completed);
        let completed_at = if new_completed { Some(now_ms) } else { None };
        self.conn
            .execute(
                "UPDATE tasks
                 SET completed = ?1,
                     completed_at_ms = ?2,
                     updated_at_ms = ?3
                 WHERE id = ?4",
                params![new_completed as i64, completed_at, now_ms, task.id],
            )
            .map_err(|e| format!("db error toggling task: {e}"))?;

        self.resolve_task(&task.id)
    }

    pub fn delete_task(&self, id_or_prefix: &str, now_ms: i64) -> Result<String, String> {
        let task = self.resolve_task(id_or_prefix)?;
        self.conn
            .execute(
                "UPDATE tasks SET deleted_at_ms = ?1, updated_at_ms = ?1 WHERE id = ?2",
                params![now_ms, task.id],
            )
            .map_err(|e| format!("db error soft-deleting task: {e}"))?;
        // Unlink from pomodoro_state if currently linked
        let _ = self.conn.execute(
            "UPDATE pomodoro_state SET linked_task_id = NULL, updated_at_ms = ?1
             WHERE id = 1 AND linked_task_id = ?2",
            params![now_ms, task.id],
        );
        Ok(task.id)
    }

    // -------------------------------------------------------------------------
    // Blocked Websites
    // -------------------------------------------------------------------------

    pub fn list_blocked_sites(&self) -> Result<Vec<crate::blocker::BlockedSiteRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT domain, enabled, created_at_ms
                 FROM blocked_sites
                 ORDER BY domain ASC",
            )
            .map_err(|e| format!("db error preparing list_blocked_sites: {e}"))?;

        let rows = stmt
            .query_map([], |r| {
                Ok(crate::blocker::BlockedSiteRecord {
                    domain: r.get(0)?,
                    enabled: r.get::<_, i64>(1)? != 0,
                    created_at_ms: r.get(2)?,
                })
            })
            .map_err(|e| format!("db error listing blocked_sites: {e}"))?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("db error decoding blocked_site: {e}"))?);
        }
        Ok(out)
    }

    pub fn enabled_blocked_domains(&self) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT domain FROM blocked_sites WHERE enabled = 1 ORDER BY domain ASC",
            )
            .map_err(|e| format!("db error preparing enabled_blocked_domains: {e}"))?;

        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("db error querying enabled_blocked_domains: {e}"))?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("db error decoding domain: {e}"))?);
        }
        Ok(out)
    }

    pub fn add_blocked_sites(
        &self,
        raw_domains: &[String],
        now_ms: i64,
    ) -> Result<Vec<crate::blocker::BlockedSiteRecord>, String> {
        if raw_domains.is_empty() {
            return Err("provide at least one domain to block".to_string());
        }
        let mut added = Vec::new();
        for raw in raw_domains {
            let domain = crate::blocker::normalize_domain(raw)?;
            self.conn
                .execute(
                    "INSERT INTO blocked_sites (domain, enabled, created_at_ms)
                     VALUES (?1, 1, ?2)
                     ON CONFLICT(domain) DO UPDATE SET enabled = 1",
                    params![domain, now_ms],
                )
                .map_err(|e| format!("db error adding blocked site '{domain}': {e}"))?;
            added.push(crate::blocker::BlockedSiteRecord {
                domain,
                enabled: true,
                created_at_ms: now_ms,
            });
        }
        Ok(added)
    }

    pub fn remove_blocked_sites(&self, raw_domains: &[String]) -> Result<Vec<String>, String> {
        if raw_domains.is_empty() {
            return Err("provide at least one domain to unblock".to_string());
        }
        let mut removed = Vec::new();
        for raw in raw_domains {
            let domain = crate::blocker::normalize_domain(raw)?;
            let count = self
                .conn
                .execute("DELETE FROM blocked_sites WHERE domain = ?1", params![domain])
                .map_err(|e| format!("db error removing blocked site '{domain}': {e}"))?;
            if count > 0 {
                removed.push(domain);
            }
        }
        Ok(removed)
    }

    pub fn set_blocked_site_enabled(
        &self,
        raw_domain: &str,
        enabled: bool,
    ) -> Result<crate::blocker::BlockedSiteRecord, String> {
        let domain = crate::blocker::normalize_domain(raw_domain)?;
        let count = self
            .conn
            .execute(
                "UPDATE blocked_sites SET enabled = ?1 WHERE domain = ?2",
                params![enabled as i64, domain],
            )
            .map_err(|e| format!("db error updating blocked site '{domain}': {e}"))?;
        if count == 0 {
            return Err(format!("blocked site not found: {domain}"));
        }
        self.conn
            .query_row(
                "SELECT domain, enabled, created_at_ms FROM blocked_sites WHERE domain = ?1",
                params![domain],
                |r| {
                    Ok(crate::blocker::BlockedSiteRecord {
                        domain: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                        created_at_ms: r.get(2)?,
                    })
                },
            )
            .map_err(|e| format!("db error reading blocked site '{domain}': {e}"))
    }

    // ---- Silent Countdowns & Hidden Calendar Events ----

    fn row_to_countdown(row: &rusqlite::Row<'_>) -> rusqlite::Result<CountdownRecord> {
        Ok(CountdownRecord {
            id: row.get(0)?,
            label: row.get(1)?,
            target_at_ms: row.get(2)?,
            has_time: row.get::<_, i64>(3)? != 0,
            created_at_ms: row.get(4)?,
            updated_at_ms: row.get(5)?,
        })
    }

    pub fn add_countdown(
        &self,
        label: &str,
        target_at_ms: i64,
        has_time: bool,
        now_ms: i64,
    ) -> Result<CountdownRecord, String> {
        let label = label.trim();
        if label.is_empty() {
            return Err("countdown label cannot be empty".to_string());
        }
        let id = Uuid::now_v7().to_string();
        self.conn
            .execute(
                "INSERT INTO countdowns (id, label, target_at_ms, has_time, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id, label, target_at_ms, i64::from(has_time), now_ms],
            )
            .map_err(|e| format!("db error inserting countdown: {e}"))?;
        Ok(CountdownRecord {
            id,
            label: label.to_string(),
            target_at_ms,
            has_time,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    pub fn list_countdowns(&self) -> Result<Vec<CountdownRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, label, target_at_ms, has_time, created_at_ms, updated_at_ms
                 FROM countdowns
                 WHERE deleted_at_ms IS NULL
                 ORDER BY target_at_ms ASC, created_at_ms ASC",
            )
            .map_err(|e| format!("db error preparing countdown list: {e}"))?;
        let rows = stmt
            .query_map([], Self::row_to_countdown)
            .map_err(|e| format!("db error querying countdowns: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("db error reading countdown row: {e}"))?);
        }
        Ok(out)
    }

    pub fn resolve_countdown(&self, id_or_query: &str) -> Result<CountdownRecord, String> {
        let trimmed = id_or_query.trim();
        if trimmed.is_empty() {
            return Err("countdown id or label is required".to_string());
        }
        if let Some(exact) = self
            .conn
            .query_row(
                "SELECT id, label, target_at_ms, has_time, created_at_ms, updated_at_ms
                 FROM countdowns
                 WHERE id = ?1 AND deleted_at_ms IS NULL",
                params![trimmed],
                Self::row_to_countdown,
            )
            .optional()
            .map_err(|e| format!("db error looking up countdown: {e}"))?
        {
            return Ok(exact);
        }

        let all = self.list_countdowns()?;
        let prefix_matches: Vec<CountdownRecord> = all
            .iter()
            .filter(|c| c.id.starts_with(trimmed))
            .cloned()
            .collect();
        if prefix_matches.len() == 1 {
            return Ok(prefix_matches[0].clone());
        }
        if prefix_matches.len() > 1 {
            return Err(format!("ambiguous countdown id prefix: {trimmed}"));
        }

        let q_lower = trimmed.to_ascii_lowercase();
        let label_matches: Vec<CountdownRecord> = all
            .into_iter()
            .filter(|c| c.label.to_ascii_lowercase().contains(&q_lower))
            .collect();
        if label_matches.len() == 1 {
            return Ok(label_matches[0].clone());
        }
        if label_matches.len() > 1 {
            return Err(format!("ambiguous countdown query '{trimmed}'"));
        }
        Err(format!("countdown not found: {trimmed}"))
    }

    pub fn delete_countdown(
        &self,
        id_or_query: &str,
        now_ms: i64,
    ) -> Result<CountdownRecord, String> {
        let rec = self.resolve_countdown(id_or_query)?;
        self.conn
            .execute(
                "UPDATE countdowns SET deleted_at_ms = ?1, updated_at_ms = ?1 WHERE id = ?2",
                params![now_ms, rec.id],
            )
            .map_err(|e| format!("db error soft-deleting countdown: {e}"))?;
        Ok(rec)
    }

    pub fn hide_calendar_countdown(&self, event_key: &str, now_ms: i64) -> Result<(), String> {
        let key = event_key.trim();
        if key.is_empty() {
            return Err("calendar event key cannot be empty".to_string());
        }
        self.conn
            .execute(
                "INSERT OR REPLACE INTO hidden_calendar_countdowns (event_key, hidden_at_ms)
                 VALUES (?1, ?2)",
                params![key, now_ms],
            )
            .map_err(|e| format!("db error hiding calendar countdown: {e}"))?;
        Ok(())
    }

    pub fn unhide_all_calendar_countdowns(&self) -> Result<usize, String> {
        let n = self
            .conn
            .execute("DELETE FROM hidden_calendar_countdowns", [])
            .map_err(|e| format!("db error unhiding calendar countdowns: {e}"))?;
        Ok(n)
    }

    pub fn list_hidden_calendar_countdowns(&self) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT event_key FROM hidden_calendar_countdowns ORDER BY event_key ASC")
            .map_err(|e| format!("db error preparing hidden calendar list: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("db error querying hidden calendar list: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("db error reading hidden calendar key: {e}"))?);
        }
        Ok(out)
    }
}

fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_dash = true;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_seeding_are_idempotent() {
        let dir = std::env::temp_dir().join(format!("tether-db-test-{}", Uuid::now_v7()));
        let db_path = dir.join("tether.db");

        {
            let db = Database::open(&db_path).expect("open db first time");
            let version: String = db
                .connection()
                .query_row(
                    "SELECT value FROM sync_meta WHERE key = 'schema_version'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(version, "1");

            let device_id: String = db
                .connection()
                .query_row(
                    "SELECT value FROM sync_meta WHERE key = 'device_id'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!device_id.is_empty());

            let profile_count: i64 = db
                .connection()
                .query_row("SELECT COUNT(*) FROM pomodoro_profiles", [], |r| r.get(0))
                .unwrap();
            assert_eq!(profile_count, 3);

            let inbox_count: i64 = db
                .connection()
                .query_row(
                    "SELECT COUNT(*) FROM todo_lists WHERE slug = 'inbox'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(inbox_count, 1);
        }

        {
            let db = Database::open(&db_path).expect("reopen db");
            let profile_count: i64 = db
                .connection()
                .query_row("SELECT COUNT(*) FROM pomodoro_profiles", [], |r| r.get(0))
                .unwrap();
            assert_eq!(profile_count, 3);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pomodoro_cycle_and_linked_task_increment() {
        let dir = std::env::temp_dir().join(format!("tether-pomo-test-{}", Uuid::now_v7()));
        let db_path = dir.join("tether.db");
        let mut db = Database::open(&db_path).expect("open db");

        let t0 = 1_700_000_000_000_i64;
        // Create fast test profile: 2s focus, 1s short break, 3s long break, 2 cycles
        let prof = db
            .upsert_pomodoro_profile("fast", 2, 1, 3, 2, false, false, t0)
            .unwrap();
        assert_eq!(prof.cycles_before_long, 2);

        let task = db
            .add_task(
                NewTaskInput {
                    title: "Ship Phase 2".to_string(),
                    estimated_pomos: 2,
                    ..Default::default()
                },
                t0,
            )
            .unwrap();

        // Start focus cycle 1 linked to task
        let (st, _) = db.pomo_start(Some("fast"), Some(&task.id), t0).unwrap();
        assert_eq!(st.phase, PomodoroPhase::Focus);
        assert_eq!(st.status, PomodoroStatus::Running);
        assert_eq!(st.cycle_index, 1);
        assert_eq!(st.target_at_ms, Some(t0 + 2000));

        // Fire cycle 1 -> should log session, increment task completed_pomos to 1, await short_break
        let fired1 = db.fire_due_pomodoro(t0 + 2000).unwrap().expect("fired 1");
        assert_eq!(fired1.completed_phase, PomodoroPhase::Focus);
        assert_eq!(fired1.next_phase, PomodoroPhase::ShortBreak);
        assert_eq!(fired1.next_status, PomodoroStatus::AwaitingNext);

        let task_after_1 = db.resolve_task(&task.id).unwrap();
        assert_eq!(task_after_1.completed_pomos, 1);

        // Start short break -> complete -> await focus cycle 2
        let (st_b, _) = db.pomo_start(None, None, t0 + 3000).unwrap();
        assert_eq!(st_b.phase, PomodoroPhase::ShortBreak);
        let fired_b = db.fire_due_pomodoro(t0 + 4000).unwrap().expect("fired break");
        assert_eq!(fired_b.completed_phase, PomodoroPhase::ShortBreak);
        assert_eq!(fired_b.next_phase, PomodoroPhase::Focus);

        // Start focus cycle 2 -> complete -> should enter long_break!
        let (st_f2, _) = db.pomo_start(None, None, t0 + 5000).unwrap();
        assert_eq!(st_f2.phase, PomodoroPhase::Focus);
        assert_eq!(st_f2.cycle_index, 2);
        let fired2 = db.fire_due_pomodoro(t0 + 7000).unwrap().expect("fired 2");
        assert_eq!(fired2.next_phase, PomodoroPhase::LongBreak);

        let task_after_2 = db.resolve_task(&task.id).unwrap();
        assert_eq!(task_after_2.completed_pomos, 2);

        let stats = db.pomodoro_today_stats(t0 - 10_000).unwrap();
        assert_eq!(stats.completed_focus_today, 2);
        assert_eq!(stats.focus_seconds_today, 4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn progressive_pomodoro_checkpoints_cap_and_override() {
        let dir = std::env::temp_dir().join(format!("tether-prog-test-{}", Uuid::now_v7()));
        let db_path = dir.join("tether.db");
        let mut db = Database::open(&db_path).expect("open db");

        let t0 = 1_700_000_000_000_i64;
        // Configure progressive mode: 10m chunks, 30m soft cap, 5m break
        let (st, prof) = db
            .pomo_configure(
                PomodoroConfigPatch {
                    mode: Some(PomodoroMode::Progressive),
                    focus_sec: None,
                    short_break_sec: Some(300),
                    long_break_sec: None,
                    prog_chunk_sec: Some(600),
                    prog_max_sec: Some(1800),
                },
                t0,
            )
            .unwrap();
        assert_eq!(st.mode, PomodoroMode::Progressive);
        assert_eq!(st.remaining_ms, 600_000);
        assert_eq!(prof.short_break_sec, 300);

        // Start 1st 10m chunk
        let (st1, _) = db.pomo_start(None, None, t0).unwrap();
        assert_eq!(st1.target_at_ms, Some(t0 + 600_000));

        // Checkpoint 1 (10m) -> prompt = "extend"
        let f1 = db.fire_due_pomodoro(t0 + 600_000).unwrap().unwrap();
        assert_eq!(f1.prog_prompt.as_deref(), Some("extend"));
        assert_eq!(f1.prog_elapsed_sec, 600);

        // Extend +10m -> Checkpoint 2 (20m) -> prompt = "extend"
        db.pomo_extend(t0 + 605_000).unwrap();
        let f2 = db.fire_due_pomodoro(t0 + 1_205_000).unwrap().unwrap();
        assert_eq!(f2.prog_prompt.as_deref(), Some("extend"));
        assert_eq!(f2.prog_elapsed_sec, 1200);

        // Extend +10m -> Checkpoint 3 (30m soft cap) -> prompt = "cap_reached"
        db.pomo_extend(t0 + 1_210_000).unwrap();
        let f3 = db.fire_due_pomodoro(t0 + 1_810_000).unwrap().unwrap();
        assert_eq!(f3.prog_prompt.as_deref(), Some("cap_reached"));
        assert_eq!(f3.prog_elapsed_sec, 1800);

        // Override cap +10m -> still allowed, elapsed reaches 2400 (40m)
        db.pomo_extend(t0 + 1_815_000).unwrap();
        let f4 = db.fire_due_pomodoro(t0 + 2_415_000).unwrap().unwrap();
        assert_eq!(f4.prog_prompt.as_deref(), Some("cap_reached"));
        assert_eq!(f4.prog_elapsed_sec, 2400);

        // Take break -> resets progressive streak to 0 and runs short_break (300s)
        let (stb, _) = db.pomo_take_break(t0 + 2_420_000).unwrap();
        assert_eq!(stb.phase, PomodoroPhase::ShortBreak);
        assert_eq!(stb.status, PomodoroStatus::Running);
        assert_eq!(stb.prog_elapsed_sec, 0);
        assert_eq!(stb.prog_prompt, "");

        let _ = fs::remove_dir_all(&dir);
    }
}
