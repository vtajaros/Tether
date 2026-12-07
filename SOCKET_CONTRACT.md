# Tether — Finalized Unix Socket NDJSON Contract (Protocol v1)

This document is the authoritative handoff contract between the **Rust backend (`tether`)** and the **Quickshell UI/QML agent** (`Bar.qml`, `TimerCard.qml`, and `Morph` integration).

---

## 1. Transport & Quickshell Connection Pattern

- **Socket path:** `$XDG_RUNTIME_DIR/tether.sock` (on this host: `/run/user/1000/tether.sock`, permissions `0600`)
- **Framing:** Line-delimited JSON (**NDJSON**, `\n`-terminated UTF-8) over a Unix stream socket.
- **Native Quickshell Support (Verified in Phase 0):** Quickshell `0.3.2` natively exports `Quickshell.Io.Socket` (`QLocalSocket`) and `Quickshell.Io.SplitParser`. **Connect directly** without a `Process` pipe bridge (`tether watch` remains available for debugging).
- **On connect:** The daemon immediately pushes one `snapshot` frame followed by any unacknowledged `fired` alert frames (e.g. overdue timers from suspend/boot).
- **UI Countdown Rule (Zero Daemon Polling):** The daemon **does not** emit 1-second ticks. Each running timer/Pomodoro includes `target_at_ms` (UTC epoch ms) and each snapshot includes `server_time_ms`. QML should compute `remaining_ms = Math.max(0, target_at_ms - Date.now())` (or `overdue_ms = Math.max(0, Date.now() - fired_at_ms)` for `state === "fired"`) using a QML `Timer` that runs **only** while at least one timer/Pomodoro is `running` or `fired` (and stops completely when idle!).

### Minimal Quickshell `Socket` Client Skeleton

```qml
import QtQuick
import Quickshell
import Quickshell.Io

Socket {
    id: tetherSocket
    path: (Quickshell.env("XDG_RUNTIME_DIR") || "/run/user/1000") + "/tether.sock"
    connected: true

    parser: SplitParser {
        splitMarker: "\n"
        onRead: line => {
            if (!line || !line.trim()) return;
            const msg = JSON.parse(line);
            if (msg.type === "snapshot") handleSnapshot(msg);
            else if (msg.type === "fired") handleFired(msg);
            else if (msg.type === "response") handleResponse(msg);
        }
    }

    function send(op, fields, reqId) {
        if (!connected) return;
        const payload = Object.assign({ op: op, req_id: reqId || String(Date.now()) }, fields || {});
        write(JSON.stringify(payload) + "\n");
        flush();
    }
}
```

Reconnect on `connectionStateChanged` / `error` with bounded backoff (e.g., 1s -> 2s -> 5s).

---

## 2. Server -> Client Messages

### 2.1 `snapshot`
Sent immediately on connect and broadcast to all connected clients on every state mutation.

```json
{
  "type": "snapshot",
  "protocol": 1,
  "server_time_ms": 1765100000000,
  "dnd": false,
  "next_target_ms": 1765100600000,
  "timers": [
    {
      "id": "0195f8d0-...",
      "kind": "timer",
      "label": "tea",
      "state": "running",
      "duration_ms": 600000,
      "remaining_ms": 599420,
      "target_at_ms": 1765100600000,
      "fired_at_ms": null,
      "overdue_ms": 0,
      "snooze_count": 0
    }
  ],
  "pomodoro": {
    "profile_id": "0195f8cf-...",
    "profile_name": "classic",
    "phase": "idle",
    "status": "idle",
    "cycle_index": 0,
    "cycles_before_long": 4,
    "duration_ms": 1500000,
    "remaining_ms": 1500000,
    "target_at_ms": null,
    "linked_task_id": null,
    "linked_task_title": null,
    "completed_focus_today": 2,
    "focus_seconds_today": 3000
  },
  "pomodoro_profiles": [
    {
      "id": "0195f8cf-...",
      "name": "classic",
      "focus_sec": 1500,
      "short_break_sec": 300,
      "long_break_sec": 900,
      "cycles_before_long": 4,
      "auto_start_focus": false,
      "auto_start_break": false,
      "is_builtin": true,
      "updated_at_ms": 1765090000000
    }
  ],
  "todo_lists": [
    {
      "id": "0195f8cf-...",
      "name": "Inbox",
      "slug": "inbox",
      "sort_order": 0.0,
      "archived": false,
      "created_at_ms": 1765090000000,
      "updated_at_ms": 1765090000000
    }
  ],
  "tasks": [
    {
      "id": "0195f8d1-...",
      "list_id": "0195f8cf-...",
      "parent_id": null,
      "title": "Review PR",
      "notes": "",
      "completed": false,
      "completed_at_ms": null,
      "archived": false,
      "priority": 1,
      "due_at_ms": null,
      "due_has_time": false,
      "estimated_pomos": 2,
      "completed_pomos": 1,
      "sort_order": 1.0,
      "created_at_ms": 1765095000000,
      "updated_at_ms": 1765095000000
    }
  ],
  "config": {
    "presets_minutes": [5, 10, 15, 25, 30, 60],
    "auto_open": "never",
    "dnd": {
      "timers_alert": true,
      "reminders_alert": true,
      "pomodoro_visual_only": true
    },
    "sound_muted": false,
    "sound_volume": 0.85
  }
}
```

**Enum Values:**
- `timers[].kind`: `"timer" | "reminder"`
- `timers[].state`: `"running" | "paused" | "fired"` (dismissed/cancelled/deleted timers are excluded from active `timers`)
- `pomodoro.phase`: `"idle" | "focus" | "short_break" | "long_break"`
- `pomodoro.status`: `"idle" | "running" | "paused" | "awaiting_next"`
- `config.auto_open`: `"never" | "on_alert" | "pomodoro_only"`
- `tasks[].priority`: `0` (none), `1` (low), `2` (medium), `3` (high)

### 2.2 `fired`
Emitted when any timer, reminder, or Pomodoro phase reaches its deadline (and re-emitted on connect for unacknowledged alerts until `alert.ack` or dismiss/snooze/reset/delete).

```json
{
  "type": "fired",
  "alert_id": "0195f8d2-...",
  "timer_id": "0195f8d0-...",
  "kind": "timer",
  "label": "tea",
  "fired_at_ms": 1765100600000,
  "overdue_ms": 0,
  "visual_only": false,
  "away": false
}
```

For Pomodoro completions (`kind === "pomodoro"`), `timer_id` is `"pomodoro"` and two additional fields are included:
- `phase`: `"focus" | "short_break" | "long_break"` (phase that just finished)
- `next_phase`: `"focus" | "short_break" | "long_break"` (next phase queued)

**UI Guidance:**
- When receiving `fired`, display the toast/alert banner and respect `config.auto_open` (`"on_alert"` opens popup for any alert; `"pomodoro_only"` opens popup only when `kind === "pomodoro"`).
- If `visual_only === true`, the daemon suppressed sound & desktop notifications due to DND — show only a calm visual indicator in the bar/card.
- Send `alert.ack` (`{ "op": "alert.ack", "alert_id": msg.alert_id }`) once the UI has presented/acknowledged the alert so reconnecting clients won't replay it.

### 2.3 `response`
Sent only to the requesting client, correlated via `req_id`.

```json
{"type":"response","req_id":"r1","ok":true,"data":{...}}
```
```json
{"type":"response","req_id":"r1","ok":false,"error":"human-readable error"}
```

---

## 3. Client -> Server Requests

All requests accept parameters either **flat** at the top level (`{"op":"timer.pause","req_id":"1","id":"..."}`) or nested under `"params"`. `req_id` is optional (echoed back as string).

### 3.1 Core & Natural-Language Morph Integration
| `op` | Fields | Response `data` | Notes |
| :--- | :--- | :--- | :--- |
| `ping` | — | `{ "pong": true, "server_time_ms": i64 }` | Health check |
| `snapshot` | — | Full snapshot object | On-demand refresh |
| `parse` | `text: string` | `{ "intent": {...}, "preview": "..." }` | Use for live Morph preview as user types |
| `quick` | `text: string` | `{ "timer": ..., "intent": ..., "preview": ... }` OR `{ "pomodoro": ..., "intent": ..., "preview": ... }` | Executes timer, reminder, or `pomo <f>/<b>` |

**Supported `parse`/`quick` syntaxes:**
- `remindme 10 min tea` / `remind 10m tea` / `remindme 1h30m stretch`
- `in 2h call mom` / `in 45s check kettle`
- `at 15:30 standup` / `at 3:30pm standup` / `at 9am` (auto-rolls to tomorrow if past)
- `tomorrow 9am pay rent` / `tomorrow at 14:00 dentist`
- `timer 25m` / `timer 5 min eggs` / `timer 1h 15m roast` / `5s` / `5m [label]` / `1m5s` (bare durations with explicit units)
- `pomo 50/10` / `pomo 25/5` (matches built-in profile or creates custom profile and starts focus)

### 3.2 Timers & Reminders
| `op` | Fields | Notes |
| :--- | :--- | :--- |
| `timer.add` | `kind?: "timer"\|"reminder"`, `duration_ms?: i64`, `target_at_ms?: i64`, `label?: string` | Defaults `kind = "timer"`; requires `duration_ms` or `target_at_ms` |
| `timer.pause` | `id: string` | Exact UUID or unique prefix |
| `timer.resume` | `id: string` | Resumes `paused` timer |
| `timer.adjust` | `id: string`, `delta_ms: i64` | Positive or negative delta (e.g. `+60000`, `-60000`) |
| `timer.reset` | `id: string` | Resets to full `duration_ms` in `paused` state |
| `timer.snooze` | `id: string`, `duration_ms?: i64` | Defaults to `300000` (5 min); increments `snooze_count` |
| `timer.dismiss` | `id: string` | Clears fired alert & removes from active `timers` |
| `timer.delete` | `id: string` | Soft-delete tombstone (`deleted_at_ms`) |

### 3.3 Pomodoro Engine
| `op` | Fields | Notes |
| :--- | :--- | :--- |
| `pomo.start` | `profile?: string`, `task_id?: string`, `focus_min?: u32`, `break_min?: u32` | Starts focus (from `idle`), resumes (`paused`), or starts next phase (`awaiting_next`) |
| `pomo.pause` | — | Pauses running phase |
| `pomo.resume` | — | Resumes paused phase |
| `pomo.skip` | — | Advances to next phase (`focus` -> `short_break`/`long_break` -> `focus`) |
| `pomo.stop` | — | Alias `pomo.reset`; returns to `idle` |
| `pomo.profile.set` | `profile: string` | Profile name (`classic`, `deep-50`, `deep-90`, custom) or UUID |
| `pomo.profile.upsert` | `name`, `focus_sec`, `short_break_sec`, `long_break_sec`, `cycles_before_long?`, `auto_start_focus?`, `auto_start_break?` | Create or update custom profile |
| `pomo.link_task` | `task_id?: string` | Link a task (omit or empty string to unlink); completed focus increments `task.completed_pomos` |

### 3.4 Todo Lists & Tasks
| `op` | Fields | Notes |
| :--- | :--- | :--- |
| `list.add` | `name: string`, `slug?: string` | Creates a new todo list |
| `list.rename` | `id: string`, `name: string` | `id` accepts UUID or slug |
| `list.delete` | `id: string` | Soft-deletes list & its tasks (built-in `inbox` protected) |
| `task.add` | `title: string`, `list_id?: string`, `parent_id?: string`, `notes?: string`, `priority?: 0..3`, `due_at_ms?: i64`, `due_has_time?: bool`, `estimated_pomos?: i64` | Defaults to `inbox` list |
| `task.update` | `id: string`, optional patch fields (`title`, `notes`, `priority`, `due_at_ms`, `due_has_time`, `estimated_pomos`, `sort_order`, `list_id`, `archived`) | Pass `"due_at_ms": null` to clear due date |
| `task.toggle` | `id: string`, `completed?: bool` | Toggles if `completed` omitted |
| `task.delete` | `id: string` | Soft-deletes task and unlinks from Pomodoro if linked |

### 3.5 DND, Sound & Alerts
| `op` | Fields | Notes |
| :--- | :--- | :--- |
| `client.set_dnd` | `dnd: bool` | Syncs desktop DND state into daemon (broadcasts updated `snapshot`) |
| `sound.set` | `muted?: bool`, `volume?: f64` | Runtime mute/volume toggle (`0.0..=1.5`) |
| `alert.ack` | `alert_id: string` | Acknowledges a `fired` alert |
| `alert.test` | `kind?: "timer"\|"reminder"\|"pomodoro"`, `label?: string` | Fires a test alert (chime + notification + away hook) |

---

## 4. Handoff Notes for the UI/QML Agent

1. **Daemon & Binary Location:**
   - Release binary: `/home/delata/Shared/Projects/tether/target/release/tether` (`934 KB`, ~`5.4 MB` idle RSS, `0` idle wakeups)
   - Sample user unit: `/home/delata/Shared/Projects/tether/systemd/tether.service` (expects `~/.local/bin/tether`, not yet enabled)
2. **Recommended Quickshell Architecture:**
   - Create a singleton service (e.g., `TetherService.qml`) holding the single `Quickshell.Io.Socket` connection, reactive properties bound to `snapshot`, and a local display-tick `Timer` active **only** when `timers.some(t => t.state === "running" || t.state === "fired") || pomodoro.status === "running"`.
   - **Bar pill (`Bar.qml`):** Show nearest running timer/Pomodoro countdown (or urgent fired badge + overdue elapsed time); hide or show compact icon when nothing is active.
   - **Popup card (`TimerCard.qml`):** Tabbed or stacked view for **Timers/Reminders** (presets from `config.presets_minutes`, quick +1m/-1m adjust, pause/resume/snooze/dismiss), **Pomodoro** (profile picker from `pomodoro_profiles`, linked task selector, today's focus counter), and **Tasks** (lists + inline quick-add + checkbox toggle + link-to-pomo button).
   - **Morph integration:** Call `tetherSocket.send("parse", { text })` on input change to display `preview` live, and `tetherSocket.send("quick", { text })` on Enter.
3. **Syncing DND from Quickshell:** When Quickshell's notification center toggles DND, call `tetherSocket.send("client.set_dnd", { dnd: isDnd })` so daemon sound/notification/visual-only rules stay in sync.
