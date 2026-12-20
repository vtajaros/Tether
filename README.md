# Tether

**Tether** is an offline-first, ultra-low-RAM Rust daemon and CLI (`tether`) for **Arch Linux + Hyprland + Quickshell** that powers timers, natural-language reminders, Classic & Progressive Pomodoro sessions, and sync-ready tasks.

Designed for zero background waste:
- **~1.2–5.4 MB RSS idle** (`934 KB` stripped LTO single binary)
- **Zero CPU wakeups when idle** (`epoll_wait(..., -1)` + Linux `timerfd` with `CLOCK_REALTIME`, `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`, disarmed completely when nothing is running)
- **Suspend & crash resilient** — SQLite WAL persistence recovers running timers across `SIGKILL`, reboots, and system suspend, preserving exact `fired_at_ms` deadlines so overdue time is always accurate
- **100% offline** — zero cloud dependencies or API keys, with a sync-ready schema (UUIDv7 IDs, `updated_at_ms`, `deleted_at_ms` tombstones)

---

## Features

### Timers & Natural-Language Reminders
- **Hand-written deterministic parser** (no heavy date crates) shared identically by `tether parse`, `tether quick`, the Quickshell drawer, and Morph/Walker:
  - **Bare duration shorthands:** `5s`, `5m tea`, `1m5s`, `1h 15m roast`
  - **Explicit timers:** `timer 25m`, `timer 5 min eggs`, `timer 1h30m20s`
  - **Relative reminders:** `remindme 10 min tea`, `remind 10m tea`, `in 2h call mom`, `in 45s check kettle`
  - **Clock-time reminders (with automatic next-day rollover):** `at 15:30 standup`, `at 3:30pm standup`, `at 9am`, `tomorrow 9am pay rent`, `tomorrow at 14:00 dentist`
  - **Pomodoro quick-start:** `pomo 25/5`, `pomo 50/10`
- **`@` shorthand & dated reminders:** `@15:30 tea`, `@3pm call`, `@tom 12:30 get groceries`, `@fri 14:00 dentist`, `@12-25 09:00`. Date words: `today`/`tonight`, `tomorrow`/`tmr`/`tmrw`/`tom`, `nw`/`nextweek` (next Monday), `+3d`, weekday names, `MM-DD`, `YYYY-MM-DD`.
- **Quick tasks (`/t` or `/task`):** `/t buy milk !2 #groceries due fri 14:00`, `/t get groceries @tom 12:30`, `/t dentist @fri 3pm`, `/t pay rent @tom` (date only = all-day due), `/t call @5pm` (time only rolls to tomorrow if passed). Past due times are rejected.
- **Live operations:** pause, resume, `+1m` / `-1m` adjust, reset, dismiss, soft-delete.
- **Recurring reminders:** schedule daily, selected weekdays, monthly, or fixed-interval reminders with `/daily 21:00 wind down`, `/weekly weekdays 09:00 standup`, `/monthly 1st 09:00 rent`, or `/every 45m stretch`. Use `/list`, `/pause <name or id>`, `/resume <name or id>`, and `/rm <name or id>` to manage reminders and schedules.
- **Calendar import:** `/import ~/calendar.ics` imports upcoming events from an iCalendar file; `/import` syncs configured paths. Tether also scans calendar directories recursively, imports events within the lookahead window as reminders (timed events alert before their start; all-day events alert at 09:00), and skips already-imported event UIDs.

### Classic & Progressive Pomodoro Engine
- **Classic Mode** (default `25m` work / `5m` break): adjustable Work and Break durations, cycle tracking, and daily focus session stats (`completed_focus_today`, `focus_seconds_today`).
- **Progressive Mode** (default `10m` chunks → `30m` soft cap, `5m` break — all adjustable):
  - At each `10m` checkpoint (`10m`, `20m`), pauses and prompts **`+10m Continue`** or **`Take Break`**.
  - At the `30m` soft cap, flips primary action to **`Take Break`** with an optional **`Override +10m`** if you're still in flow.
- **Task Linking:** link any task to Pomodoro so completed focus blocks automatically increment `tasks.completed_pomos`.

### Sync-Ready Local Storage (SQLite WAL)
- Single database at `~/.local/share/tether/tether.db` (`PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;`).
- Tables: `sync_meta`, `todo_lists`, `tasks`, `timers`, `recurrences`, `pomodoro_profiles`, `pomodoro_state`, `pomodoro_sessions`.
- All mutable records carry UUIDv7 IDs, `updated_at_ms`, and `deleted_at_ms` soft-delete tombstones for future two-way sync.
- Recurrence schedules persist locally and compute their next occurrence using the system's local timezone.

### Alerts, Kitchen-Timer Audio, DND & Away Hook
- **Built-in synthesized PCM WAV sounds** (`~/.local/share/tether/sounds/{timer,reminder,pomodoro}.wav`) with optional `sound.custom_dir` override.
- **Scheduled reminder chime toggle:** set `sound.scheduled_chime = false` to keep scheduled/calendar reminders visual while muting their sound; ordinary timer and reminder sounds are unaffected.
- **Looping digital kitchen-timer alarm** (`timer.wav`) via a dedicated `alarm_timerfd` (30s safety cap) that stops and kills playback instantaneously on Dismiss.
- **Non-blocking playback** via `pw-play` (PipeWire) → `paplay` → `aplay`, with zombie-free `SIGCHLD` reaping in `signalfd`.
- **DND policy** (`dnd.timers_alert`, `dnd.reminders_alert`, `dnd.pomodoro_visual_only`) synced live with Quickshell's notification DND & Focus Mode.
- **Away / Lock detection:** on-demand `hyprlock` `/proc` check + `loginctl LockedHint` fallback that triggers `away.on_away_alert_cmd` with `TETHER_TITLE`, `TETHER_BODY`, `TETHER_KIND`, `TETHER_ALERT_ID`, and `TETHER_OVERDUE_MS`.

### Quickshell & Hyprland Integration
- **Direct Unix socket NDJSON protocol** (`$XDG_RUNTIME_DIR/tether.sock`, documented in [SOCKET_CONTRACT.md](SOCKET_CONTRACT.md)) consumed natively by `Quickshell.Io.Socket` + `SplitParser`.
- **Right-center Caelestia morph drawer** (`Super+D` or clicking the Tether icon next to the center clock), featuring:
  - Adjustable `HOURS : MINUTES : SECONDS` timer creator & Classic/Progressive Pomodoro steppers
  - `Tab` / `Shift+Tab` switching across **Timers → Pomodoro → Tasks**
  - `Esc` or `D` instant alarm dismissal with in-drawer shake animation
  - Bottom-anchored natural-language quick command bar with live preview
  - **Focus Mode** toggle (enables DND and temporarily disables the bar Cava visualizer)
- **Morph / Walker launcher integration:** type `5s`, `5m tea`, `1m5s`, `remindme 10m tea`, `at 15:30 standup`, or `pomo 25/5` directly in Morph for instant live preview and one-key execution.

---

## Installation (Arch Linux)

### Prerequisites
- Rust toolchain (`rustc`, `cargo`)
- System SQLite (`sqlite`)
- Audio playback: `pipewire` (`pw-play`), `paplay`, or `aplay`

### Build & Install
```bash
git clone https://github.com/vtajaros/Tether.git
cd Tether
cargo build --release
install -Dm755 target/release/tether ~/.local/bin/tether
install -Dm644 systemd/tether.service ~/.config/systemd/user/tether.service
systemctl --user daemon-reload
systemctl --user enable --now tether.service
```

---

## CLI Usage

```bash
# Daemon & live stream
tether daemon
tether status [--json]
tether watch

# Natural-language parser & quick creation
tether parse "5m tea"
tether parse "remindme 10 min stretch"
tether quick "1m5s"
tether quick "at 15:30 standup"
tether quick "pomo 25/5"
tether quick "/daily 21:00 wind down"
tether quick "/weekly mon,wed,fri 18:00 gym"
tether quick "/on tomorrow 09:00 appointment"
tether quick "/import ~/calendar.ics"
tether quick "/import" # sync paths configured below

# Timers & reminders
tether timer add 5m --label "eggs"
tether timer add 10m --label "tea" --reminder
tether timer pause <id>
tether timer resume <id>
tether timer adjust <id> +1m
tether timer reset <id>
tether timer dismiss <id>
tether timer delete <id>
tether timer list [--json]

# Pomodoro
tether pomo start [--profile classic] [--task <id>]
tether pomo pause | resume | skip | stop | extend | break
tether pomo profile [name]
tether pomo link <task_id|none>
tether pomo status [--json]

# Todo lists & tasks
tether list ls
tether list add "Work"
tether task add "Ship release" --list work --priority 2 --pomos 3
tether task toggle <id>
tether task list [--list work] [--all] [--json]
tether task delete <id>

# DND & alert test
tether dnd [on|off|toggle]
tether alert test [timer|reminder|pomodoro]
```

---

## Configuration (`~/.config/tether/config.toml`)

Auto-generated on first boot (never overwritten):

```toml
presets_minutes = [5, 10, 15, 25, 30, 60]
# "never" | "on_alert" | "pomodoro_only"
auto_open = "never"

[dnd]
timers_alert = true
reminders_alert = true
pomodoro_visual_only = true

[away]
detect_lock = true
# Optional external alert command when locked/away (receives TETHER_TITLE, TETHER_BODY, TETHER_KIND)
on_away_alert_cmd = ""

[sound]
muted = false
volume = 0.45
custom_dir = ""
scheduled_chime = true

[calendar]
# Local .ics files or directories (including khal/vdirsyncer calendars)
paths = ["~/calendars"]
lead_minutes = 10
lookahead_days = 7
```

`/import` uses the configured calendar paths; a path supplied directly to `/import <path>` overrides them. Timed events create reminders `lead_minutes` before their start, while all-day events are scheduled for 09:00 local time. Re-imports are idempotent by event UID.

---

## Testing

```bash
cargo test
```

Includes 21 unit tests (natural-language and recurrence parsing, calendar `.ics` parsing, duration/rollover edge cases, config preservation, SQLite seeding, Classic & Progressive Pomodoro cycles, DND rules, WAV synthesis) and 5 integration tests (`SIGKILL` crash recovery, 12-minute suspend/overdue recovery, full CLI/socket lifecycle, `timerfd` Pomodoro completion with linked-task increment & DND visual-only, and away-hook execution).

---

## Documentation
- [SOCKET_CONTRACT.md](SOCKET_CONTRACT.md) — Protocol v1 NDJSON wire specification for UI clients
- [PHASE0_AUDIT.md](PHASE0_AUDIT.md) — Host Arch Linux + Quickshell `0.3.2` environment audit
