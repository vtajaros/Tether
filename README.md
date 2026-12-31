<div align="center">
  <h1>⏱️ Tether</h1>
  <p><strong>Offline-first, ultra-low-RAM Rust daemon &amp; CLI for Arch Linux, Hyprland, and Quickshell — unifying timers, natural-language reminders, Classic &amp; Progressive Pomodoro, sync-ready tasks, silent countdowns, and Focus website blocking.</strong></p>

  <p>
    <img src="https://img.shields.io/badge/version-0.1.0-00C853.svg?style=flat-square" alt="version 0.1.0" />
    <img src="https://img.shields.io/badge/Rust-Edition%202021-DEA584.svg?style=flat-square&logo=rust&logoColor=black" alt="Rust Edition 2021" />
    <img src="https://img.shields.io/badge/SQLite-WAL%20%2B%20UUIDv7-003B57.svg?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL" />
    <img src="https://img.shields.io/badge/Binary-~1.3%20MB%20Stripped-2ECC71.svg?style=flat-square" alt="1.3 MB stripped binary" />
    <img src="https://img.shields.io/badge/Platform-Arch%20Linux%20%2F%20Hyprland-1793D1.svg?style=flat-square&logo=archlinux&logoColor=white" alt="Arch Linux / Hyprland" />
  </p>

  <p>
    <a href="#features">Features</a> •
    <a href="#quick-syntax--slash-commands">Quick Syntax</a> •
    <a href="#getting-started">Getting Started</a> •
    <a href="#cli-usage">CLI Usage</a> •
    <a href="#configuration">Configuration</a> •
    <a href="#architecture">Architecture</a> •
    <a href="#footprint--testing">Footprint &amp; Testing</a>
  </p>
</div>

---

**Tether** is a single-binary native **Rust** background daemon and CLI (`tether`) built for zero background waste on **Arch Linux + Hyprland + Quickshell**. It sleeps with zero CPU wakeups using Linux `epoll` + `timerfd`, recovers exact overdue deadlines across `SIGKILL`, reboots, and system suspend via SQLite WAL persistence, and communicates with Quickshell, Morph/Walker, and external tools over a local Unix Domain Socket (`$XDG_RUNTIME_DIR/tether.sock`) using NDJSON v1.

| Pillar | What It Does |
|---|---|
| **Timers, Reminders &amp; Unified Parser** | Hand-written deterministic parser for bare durations (`5m tea`), clock reminders (`@tom 12:30`), unified `/every` recurrences, and `.ics` calendar sync. |
| **Classic &amp; Progressive Pomodoro** | Traditional focus/break cycles plus Progressive `10m` checkpoint mode (`30m` soft cap with override), daily focus stats, and task linking. |
| **Tasks &amp; Silent Countdowns** | Sync-ready todo lists and dated `/t` tasks alongside silent date countdowns (`/cd`) and live Quickshell `calendar-events.json` countdowns. |
| **Focus Mode &amp; Website Blocker** | Toggles DND and reconciles a fenced `/etc/hosts` blocklist automatically during Focus Mode or active Pomodoro focus phases via a scoped helper. |
| **Zero-Waste Linux Engine &amp; Alerts** | `~1.2–5.4 MB` idle RSS, zero idle wakeups, looping digital kitchen-timer audio (`pw-play`/`paplay`/`aplay`), DND policy, and `hyprlock`/`loginctl` away hooks. |
| **Quickshell &amp; Hyprland Integration** | Direct NDJSON Unix socket consumed natively by Quickshell's right-center drawer (`Super+D`) and Morph/Walker instant live-preview commands. |

---

## Features

### ⏱️ Timers, Reminders &amp; Unified Natural-Language Parser

- **Zero-Dependency Deterministic Parser (`src/parser.rs`)**: Shared identically by `tether parse`, `tether quick`, the Quickshell drawer, and Morph/Walker so previews always match execution:
  - **Bare duration shorthands**: `5s`, `5m tea`, `1m5s`, `1h 15m roast`
  - **Explicit timers**: `timer 25m`, `timer 5 min eggs`, `timer 1h30m20s`
  - **Relative reminders**: `remindme 10 min tea`, `remind 10m tea`, `in 2h call mom`, `in 45s check kettle`
  - **Clock-time &amp; `@` shorthand reminders** (with automatic next-day rollover): `at 15:30 standup`, `at 3:30pm standup`, `tomorrow 9am pay rent`, `@15:30 tea`, `@tom 12:30 get groceries`, `@fri 14:00 dentist`, `@12-25 09:00`
  - **Date aliases**: `today`/`tonight`, `tomorrow`/`tmr`/`tmrw`/`tom`, `nw`/`nextweek` (next Monday), `+3d`, weekday names, `MM-DD`, and `YYYY-MM-DD`
- **Unified Recurring Reminders (`/every`)**: Schedule daily, selected-weekday, monthly, or fixed-interval reminders using a single command: `/every day 21:00 bedtime`, `/every mon,wed,fri 18:00 gym`, `/every 1st 09:00 rent`, `/every month 15 9am bills`, or `/every 45m stretch`. Next fire times are computed locally in the system timezone.
- **Live Timer Controls**: Pause, resume, `+1m` / `-1m` adjust, snooze (`timer snooze <id> [5m]`), reset, dismiss, and soft-delete, plus `/list`, `/pause`, `/resume`, and `/rm` quick management.
- **iCalendar (`.ics`) Sync**: `/import ~/calendar.ics` imports upcoming events from a single file, while `/import` syncs configured paths (including recursive `khal`/`vdirsyncer` directories). Timed events alert `lead_minutes` before start; all-day events alert at `09:00` local time; re-imports are idempotent by event UID.

### 🍅 Classic &amp; Progressive Pomodoro Engine

- **Classic Mode** (default `25m` work / `5m` short break / `15m` long break): Adjustable durations, cycle tracking, and daily focus telemetry (`completed_focus_today`, `focus_seconds_today`).
- **Progressive Mode** (default `10m` chunks → `30m` soft cap, `5m` break — all adjustable):
  - At each `10m` checkpoint (`10m`, `20m`), pauses and prompts **`+10m Continue`** (`pomo extend`) or **`Take Break`** (`pomo break`).
  - At the `30m` soft cap, flips the primary action to **`Take Break`** with an optional **`Override +10m`** if you are still in flow.
- **Quick-Start &amp; Task Linking**: Start ad-hoc sessions with `pomo 25/5` or `/pomo 50/10`, and link any task (`tether pomo link <task_id>`) so completed focus blocks automatically increment `tasks.completed_pomos`.

### ✅ Sync-Ready Tasks &amp; Silent Date Countdowns

- **Quick Tasks (`/t` or `/task`)**: Create prioritized, list-tagged, dated tasks in one line:
  - `/t buy milk !2 #groceries due fri 14:00`
  - `/t get groceries @tom 12:30 !1`
  - `/t pay rent @tom` (date-only = all-day due), `/t call @5pm` (time-only rolls to tomorrow if passed; past due times are rejected)
- **Silent Date Countdowns (`/cd`, `/countdown`, `/until`)**: Track upcoming exams, trips, and deadlines without noisy alarms — e.g. `/cd jan 13 Strat Python Exam`, `/countdown 2027-01-13 14:30 Exam`, or `/until in 5d Launch`.
- **Quickshell Calendar Integration**: Automatically reads Quickshell's `calendar-events.json` (`~/.config/quickshell/data/calendar-events.json`) as silent upcoming countdowns with optional holiday filtering (`include_holidays`) and per-event hide/unhide (`countdown hide` / `countdown unhide-all`).
- **Sync-Ready SQLite Schema**: All mutable records use UUIDv7 IDs, `updated_at_ms` timestamps, and `deleted_at_ms` soft-delete tombstones in `~/.local/share/tether/tether.db` (`WAL`, `foreign_keys=ON`, `busy_timeout=5000`).

### 🛡️ Focus Mode &amp; `/etc/hosts` Website Blocker

- **Automatic Reconciliation**: Enabling **Focus Mode** (`tether focus on` or `/focus on`) or starting a **Pomodoro focus phase** automatically activates your configured website blocklist; pausing, stopping, finishing focus, or shutting down the daemon cleanly restores `/etc/hosts`.
- **Strict Domain Normalization &amp; Safety**: Accepts raw domains or full URLs (e.g. `/block https://www.youtube.com/watch?v=1 reddit.com`), strips schemes/paths/ports/`www.`, rejects `localhost`, `.local`, and raw IP addresses, and writes both IPv4 (`0.0.0.0`) and IPv6 (`::`) entries for bare domains and `www.` inside a fenced `# >>> TETHER FOCUS BLOCK >>>` block.
- **Scoped Privilege Helper**: Uses a minimal root-owned helper (`/usr/local/bin/tether-hosts-helper`) with a single passwordless `sudoers` rule installed via `./scripts/install-blocker-helper.sh` — the daemon itself runs completely unprivileged.

### 🔔 Alerts, Kitchen-Timer Audio, DND &amp; Away Hook

- **Built-in Synthesized PCM WAV Sounds**: Generates `~/.local/share/tether/sounds/{timer,reminder,pomodoro}.wav` on first boot with optional `sound.custom_dir` override.
- **Looping Kitchen-Timer Alarm**: `timer.wav` loops via a dedicated `alarm_timerfd` (30 s safety cap) and terminates instantaneously on Dismiss.
- **Scheduled Reminder Chime Toggle**: Set `sound.scheduled_chime = false` to keep scheduled and calendar reminders visual-only while leaving ordinary timers audible.
- **Non-Blocking PipeWire Playback**: Dispatches via `pw-play` → `paplay` → `aplay` with zombie-free `SIGCHLD` reaping in `signalfd`.
- **DND &amp; Away / Lock Detection**: Respects live DND policy (`dnd.timers_alert`, `dnd.reminders_alert`, `dnd.pomodoro_visual_only`). When locked (`hyprlock` `/proc` check + `loginctl LockedHint` fallback), executes `away.on_away_alert_cmd` with `TETHER_TITLE`, `TETHER_BODY`, `TETHER_KIND`, `TETHER_ALERT_ID`, and `TETHER_OVERDUE_MS`.

### 🖥️ Quickshell, Hyprland &amp; Launcher Integration

- **Direct Unix Socket Protocol**: `$XDG_RUNTIME_DIR/tether.sock` speaks newline-delimited JSON (documented in [SOCKET_CONTRACT.md](SOCKET_CONTRACT.md)) consumed natively by `Quickshell.Io.Socket` + `SplitParser`.
- **Right-Center Caelestia Morph Drawer (`Super+D`)**:
  - Adjustable `HOURS : MINUTES : SECONDS` timer creator &amp; Classic/Progressive Pomodoro steppers
  - `Tab` / `Shift+Tab` switching across **Timers → Pomodoro → Tasks**
  - `Esc` or `D` instant alarm dismissal with in-drawer shake animation
  - Bottom-anchored natural-language quick command bar with live preview
  - **Focus Mode** toggle (syncs DND, website blocking, and bar Cava visualizer)
- **Morph / Walker Launcher**: Type `5s`, `5m tea`, `1m5s`, `remindme 10m tea`, `@15:30 standup`, or `pomo 25/5` directly in Morph for instant live preview and one-key execution.

---

## Quick Syntax &amp; Slash Commands

All expressions below work identically in `tether quick "<text>"`, `tether parse "<text>"`, the Quickshell quick bar, and Morph/Walker:

| Category | Examples | Behavior |
|---|---|---|
| **Timers** | `5s`, `5m tea`, `1m5s`, `timer 1h30m roast` | Starts a countdown timer with looping alarm |
| **Relative Reminders** | `remindme 10m tea`, `in 2h call mom` | Fires a reminder after the relative offset |
| **Clock &amp; `@` Reminders** | `at 15:30 standup`, `@tom 12:30 groceries`, `@fri 14:00 dentist`, `@+3d follow up` | Fires at local wall-clock time (rolls to next day if passed) |
| **Recurring (`/every`)** | `/every day 21:00 wind down`, `/every mon,wed 18:00 gym`, `/every 1st 09:00 rent`, `/every 45m stretch` | Creates a persistent local-timezone recurrence schedule |
| **Tasks (`/t`, `/task`)** | `/t buy milk !2 #groceries due fri 14:00`, `/task @tom 12:30 dentist !1` | Adds a task with optional `!0..3` priority, `#list`, and due date/time |
| **Countdowns (`/cd`)** | `/cd jan 13 Python Exam`, `/countdown 2027-01-13 14:30 Exam`, `/until in 5d Launch` | Adds a silent date/time countdown |
| **Pomodoro (`/pomo`)** | `pomo 25/5`, `/pomo 50/10`, `/pomo` | Starts Pomodoro (custom work/break or active profile) |
| **Focus &amp; Blocker** | `/focus`, `/focus on`, `/focus off`, `/block youtube.com reddit.com`, `/unblock reddit.com` | Toggles Focus Mode or edits the website blocklist |
| **Calendar &amp; Manage** | `/import`, `/import ~/calendar.ics`, `/list`, `/pause gym`, `/resume gym`, `/rm bedtime` | Syncs `.ics` calendars or manages active reminders/schedules |

---

## Getting Started

### Prerequisites

- **Rust toolchain** (`rustc`, `cargo`)
- **System SQLite** (`sqlite`)
- **Audio playback**: `pipewire` (`pw-play`), `paplay`, or `aplay`
- *(Optional)* `sudo` for installing the Focus Mode `/etc/hosts` blocker helper

### 1. Build &amp; Install Daemon + CLI

```bash
git clone https://github.com/vtajaros/Tether.git
cd Tether
cargo build --release
install -Dm755 target/release/tether ~/.local/bin/tether
install -Dm644 systemd/tether.service ~/.config/systemd/user/tether.service
systemctl --user daemon-reload
systemctl --user enable --now tether.service
```

### 2. *(Optional)* Enable Focus Website Blocking

Install `/usr/local/bin/tether-hosts-helper` and its scoped passwordless `sudoers` rule (`/etc/sudoers.d/tether-blocker`):

```bash
./scripts/install-blocker-helper.sh
```

Verify everything is ready:

```bash
tether status
tether block status
```

---

## CLI Usage

Global flags supported before any subcommand: `--socket <PATH>` (`TETHER_SOCKET_PATH`), `--db <PATH>` (`TETHER_DB_PATH`), `--config <PATH>` (`TETHER_CONFIG_PATH`). Most commands accept `--json` for scriptable output.

```bash
# Daemon, status & live NDJSON event stream
tether daemon
tether status [--json]
tether watch

# Natural-language parser & quick execution
tether parse "5m tea"
tether quick "1m5s"
tether quick "@tom 09:00 dentist"
tether quick "/every mon,wed,fri 18:00 gym"
tether quick "/t buy milk !2 #groceries @fri 14:00"
tether quick "/cd jan 13 Final Exam"
tether quick "/import"
```

<details>
<summary><b>🛠️ Full Subcommand Reference (Timers, Countdowns, Pomodoro, Tasks, Focus &amp; Blocker)</b></summary>

```bash
# Timers & reminders
tether timer add 5m --label "eggs"
tether timer add 10m --label "tea" --reminder
tether timer pause|resume|reset|dismiss|delete <id>
tether timer adjust <id> +1m
tether timer snooze <id> [5m]
tether timer list [--json]

# Silent date countdowns (alias: `tether cd`)
tether countdown add 2027-01-13 14:30 "Final Exam"
tether countdown list [--json]
tether countdown delete <id|label>
tether countdown hide <event_key>
tether countdown unhide-all

# Pomodoro (alias: `tether pomodoro`)
tether pomo start [--profile classic|progressive] [--task <id>]
tether pomo pause | resume | skip | stop | extend | break
tether pomo profile [name]
tether pomo link <task_id|none>
tether pomo status [--json]

# Todo lists & tasks (alias: `tether todo`)
tether list ls
tether list add "Work"
tether list delete <id|slug>
tether task add "Ship release" --list work --priority 2 --pomos 3 --notes "Tag v0.1"
tether task toggle|done <id>
tether task list [--list work] [--all] [--json]
tether task delete <id>

# Focus Mode, Website Blocker, DND & Alert Test
tether focus [on|off|toggle]
tether block add youtube.com reddit.com
tether block rm reddit.com
tether block list
tether block status
tether dnd [on|off|toggle]
tether alert test [timer|reminder|pomodoro]
```

</details>

---

## Configuration

Auto-generated on first boot at `~/.config/tether/config.toml` and never overwritten:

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
enabled = false
# Paths to .ics files or khal/vdirsyncer directories
paths = []
lead_minutes = 10
lookahead_days = 7
# Quickshell calendar-events.json for silent date countdowns (empty string disables)
events_json_path = "~/.config/quickshell/data/calendar-events.json"
include_holidays = false
max_events = 10
```

- `/import` syncs `calendar.paths`; passing an explicit path (`/import ~/calendar.ics`) overrides it for that run.
- `calendar.events_json_path` feeds silent countdowns directly from Quickshell's calendar cache (holidays prefixed with `[Holiday]` are skipped unless `include_holidays = true`).

---

## Architecture

```mermaid
flowchart LR
    subgraph Clients ["Clients & Integrations"]
        QS["Quickshell Drawer\n(Super+D)"]
        MOR["Morph / Walker\nLauncher"]
        CLI["tether CLI\n(quick / status / watch)"]
    end

    subgraph Daemon ["tether daemon (Single-Thread epoll + timerfd + signalfd)"]
        SOCK["Unix Socket\n$XDG_RUNTIME_DIR/tether.sock\nNDJSON v1"]
        PARSE["parser.rs\nNatural Language &amp; Slash Grammar"]
        ENG["Core State Engine\nTimers · Pomodoro · Recurrences · Tasks · Countdowns"]
        CAL["calendar.rs\n.ics Sync &amp; Quickshell JSON"]
        ALERT["alerts.rs\nPCM WAV · pw-play · DND · Away Hook"]
        BLK["blocker.rs\nFocus &amp; Pomodoro Reconciler"]
    end

    subgraph System ["Local Persistence &amp; OS"]
        DB["SQLite WAL\n~/.local/share/tether/tether.db"]
        HOSTS["/etc/hosts\nvia tether-hosts-helper"]
    end

    QS <--> SOCK
    MOR <--> SOCK
    CLI <--> SOCK
    SOCK --> PARSE --> ENG
    CAL --> ENG
    ENG <--> DB
    ENG --> ALERT
    ENG --> BLK --> HOSTS
```

### Project Structure

```text
tether/
├── src/
│   ├── main.rs            # Entrypoint
│   ├── cli.rs             # CLI argument parsing, output formatting & subcommands
│   ├── client.rs          # Unix domain socket NDJSON client & `watch` streamer
│   ├── daemon.rs          # epoll + timerfd + signalfd event loop & request dispatcher
│   ├── parser.rs          # Hand-written natural-language, @date & /slash parser
│   ├── db.rs              # SQLite WAL schema (11 tables), UUIDv7 & Pomodoro state machine
│   ├── protocol.rs        # Protocol v1 request/event/snapshot payloads
│   ├── alerts.rs          # Synthesized PCM WAV audio, PipeWire playback, DND & away hook
│   ├── blocker.rs         # Domain normalization, fenced /etc/hosts renderer & helper runner
│   ├── calendar.rs        # Recursive .ics importer & Quickshell calendar-events.json loader
│   ├── config.rs          # TOML config loader with non-destructive defaults
│   └── paths.rs           # XDG path resolution & env/CLI overrides
├── scripts/
│   ├── tether-hosts-helper        # Root-owned fenced /etc/hosts updater
│   └── install-blocker-helper.sh  # Installs helper + visudo-validated sudoers rule
├── systemd/
│   └── tether.service     # systemd --user service unit
├── tests/
│   └── integration.rs     # End-to-end daemon, crash/suspend, blocker & countdown tests
├── SOCKET_CONTRACT.md     # Protocol v1 NDJSON wire specification
└── PHASE0_AUDIT.md        # Host Arch Linux + Quickshell environment audit
```

**SQLite Tables (`~/.local/share/tether/tether.db`)**: `sync_meta`, `todo_lists`, `tasks`, `timers`, `recurrences`, `pomodoro_profiles`, `pomodoro_state`, `pomodoro_sessions`, `blocked_sites`, `countdowns`, and `hidden_calendar_countdowns`.

---

## Footprint &amp; Testing

| Metric | Value |
|---|---|
| **Release Binary** | `~1.3 MB` stripped LTO single binary (`opt-level = "s"`, `lto = true`, `panic = "abort"`) |
| **Idle Memory** | `~1.2–5.4 MB` RSS |
| **Idle CPU Wakeups** | **0** (`epoll_wait(..., -1)` with disarmed `CLOCK_REALTIME` `timerfd`, `TFD_TIMER_ABSTIME \| TFD_TIMER_CANCEL_ON_SET`) |
| **Crash &amp; Suspend Recovery** | SQLite WAL preserves exact `fired_at_ms` deadlines across `SIGKILL`, reboots, and suspend |
| **Automated Test Suite** | **34 tests** (`27` unit + `7` integration) passing in `~3.2 s` |

```bash
cargo test
```

- **27 unit tests**: natural-language, `@` shorthand, `/every`, `/cd`, `/focus`, and `/block` parsing; duration/rollover edge cases; domain normalization and fenced `/etc/hosts` rendering; `.ics` and Quickshell `calendar-events.json` parsing; config preservation; SQLite schema seeding; Classic &amp; Progressive Pomodoro checkpoints/override; and WAV RIFF synthesis.
- **7 integration tests**: `SIGKILL` crash recovery, 12-minute suspend/overdue recovery, full CLI/socket lifecycle, `timerfd` Pomodoro completion with linked-task increment &amp; DND visual-only, away-hook execution, website blocker reconciliation across Focus Mode/Pomodoro/shutdown, and silent calendar + custom countdown lifecycle.

---

## Documentation

- [SOCKET_CONTRACT.md](SOCKET_CONTRACT.md) — Protocol v1 NDJSON wire specification for UI clients
- [PHASE0_AUDIT.md](PHASE0_AUDIT.md) — Host Arch Linux + Quickshell `0.3.2` environment audit
