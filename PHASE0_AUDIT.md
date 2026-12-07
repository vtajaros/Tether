# Tether — Phase 0 Environment Audit

**Date:** 2026-12-07
**Host:** Arch Linux (`arch-del`), Hyprland + Quickshell

## 1. Quickshell & Unix Domain Socket Support

- **Binary:** `/usr/bin/quickshell`
- **Version:** `Quickshell 0.3.2` (Arch Linux package)
- **Module Inspection:** `/usr/lib/qt6/qml/Quickshell/Io/quickshell-io.qmltypes`
- **Unix Domain Socket Support:** **YES (native)**
  - `Quickshell.Io` exports `Socket 0.0` (subclassing `DataStream`, backed by `QLocalSocket`), `SocketServer 0.0`, and `SplitParser 0.0`.
  - Exposed `Socket` API:
    - Properties: `path: QString`, `connected: bool`, `parser: DataStreamParser` (inherited from `DataStream`)
    - Methods: `write(QString data)`, `flush()`
    - Signals: `connectionStateChanged()`, `pathChanged()`, `error(QLocalSocket::LocalSocketError)`
- **UI Stage Recommendation:** QML can connect **directly** to `$XDG_RUNTIME_DIR/tether.sock` using `Quickshell.Io.Socket` paired with `SplitParser { splitMarker: "\n" }` for line-delimited JSON (NDJSON). No `Process` pipe bridge is required, though `tether watch` will still be implemented for CLI monitoring, debugging, and scripting.

## 2. Installed Toolchain & System Utilities

| Tool | Path | Version / Package |
| :--- | :--- | :--- |
| `rustc` | `/home/delata/.cargo/bin/rustc` | `rustc 1.100.1 (20ddd0171 2026-11-25)` |
| `cargo` | `/home/delata/.cargo/bin/cargo` | `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| `sqlite3` | `/usr/bin/sqlite3` | `3.54.1` (`libsqlite3.so.3.54.1` + `/usr/include/sqlite3.h` available via `pkg-config sqlite3`) |
| `pw-play` | `/usr/bin/pw-play` | PipeWire `1:1.6.12-1` |
| `paplay` | `/usr/bin/paplay` | `pacat 17.0-134-g77d25` |
| `aplay` | `/usr/bin/aplay` | `1.2.16` |
| `notify-send` | `/usr/bin/notify-send` | `0.8.9` |
| `hyprlock` | `/usr/bin/hyprlock` | `v0.9.7` |
| `loginctl` | `/usr/bin/loginctl` | `systemd 262 (262.2-1-arch)` |

- Note: System `libsqlite3` headers and shared library are present, allowing `rusqlite` to link dynamically against system SQLite rather than bundling SQLite — keeping the release binary smaller and memory footprint lower.

## 3. Existing Sound Assets

Both `~/.config/sounds` and `~/hyprland-dot-files-arch/.config/sounds` are separate directories with identical contents (not modified in Stage 1):

- Top-level files:
  - `generate-system-sounds.py`
  - `README.md`
  - `sounds.conf`
- `system/` audio files:
  - `login.wav` (142,124 B)
  - `logout.wav` (151,724 B)
  - `restart.wav` (190,124 B)
  - `shutdown.wav` (224,684 B)
  - `startup.wav` (220,840 B)

No timer/reminder/pomodoro alert sounds exist yet; Phase 3 can add or reference custom chimes cleanly via `sound.custom_dir` in `~/.config/tether/config.toml`.

## 4. Systemd User Daemon Availability

- **Status:** Available and running (`systemd 262.2-1-arch`, `user@1000.service` active; `quickshell.service` already runs under it).
- **`XDG_RUNTIME_DIR`:** `/run/user/1000` (socket path resolves to `/run/user/1000/tether.sock`).
- Note: `systemctl --user status` reports state `degraded` due to 1 unrelated failed user unit, which does not affect managing or starting user services.
