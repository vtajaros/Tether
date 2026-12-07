use serde::{Deserialize, Serialize};
use std::env;
use std::f64::consts::PI;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::{Config, DndConfig};

const SOUND_PACK_VERSION: &str = "3-kitchen-timer-soft";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Timer,
    Reminder,
    Pomodoro,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Reminder => "reminder",
            Self::Pomodoro => "pomodoro",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AlertEvent {
    pub alert_id: String,
    pub kind: AlertKind,
    pub title: String,
    pub body: String,
    pub overdue_ms: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlertOutcome {
    pub visual_only: bool,
    pub sound_played: bool,
    pub audio_pid: Option<u32>,
    pub notification_sent: bool,
    pub away_detected: bool,
    pub away_hook_triggered: bool,
}

/// Evaluate whether an alert should be downgraded to visual-only under DND.
pub fn is_visual_only(kind: AlertKind, dnd_active: bool, dnd_cfg: &DndConfig) -> bool {
    if !dnd_active {
        return false;
    }
    match kind {
        AlertKind::Timer => !dnd_cfg.timers_alert,
        AlertKind::Reminder => !dnd_cfg.reminders_alert,
        AlertKind::Pomodoro => dnd_cfg.pomodoro_visual_only,
    }
}

/// Ensure built-in PCM WAV sounds exist in `sounds_dir`.
/// Regenerates built-in sounds when `SOUND_PACK_VERSION` advances (custom_dir is never touched).
pub fn ensure_builtin_sounds(sounds_dir: &Path) {
    if fs::create_dir_all(sounds_dir).is_err() {
        return;
    }
    let version_file = sounds_dir.join(".pack_version");
    let current_ver = fs::read_to_string(&version_file).unwrap_or_default();
    let force_regen = current_ver.trim() != SOUND_PACK_VERSION;

    // 1. Classic piercing digital kitchen timer: rapid 4-pulse piezo burst ("BEEP-BEEP-BEEP-BEEP")
    let timer_path = sounds_dir.join("timer.wav");
    if force_regen || !timer_path.exists() {
        let _ = fs::write(&timer_path, synthesize_kitchen_timer_wav());
    }

    // 2. Crisp attention chime for reminders (double rising bell)
    let reminder_path = sounds_dir.join("reminder.wav");
    if force_regen || !reminder_path.exists() {
        let wav = synthesize_chime_wav(&[
            (783.99, 0.0, 0.14),
            (1046.50, 0.13, 0.18),
            (783.99, 0.36, 0.14),
            (1046.50, 0.49, 0.28),
        ]);
        let _ = fs::write(&reminder_path, wav);
    }

    // 3. Calm resonant two-tone chime for Pomodoro phase/checkpoint
    let pomo_path = sounds_dir.join("pomodoro.wav");
    if force_regen || !pomo_path.exists() {
        let wav = synthesize_chime_wav(&[
            (523.25, 0.0, 0.24),
            (659.25, 0.20, 0.26),
            (783.99, 0.42, 0.42),
        ]);
        let _ = fs::write(&pomo_path, wav);
    }

    if force_regen {
        let _ = fs::write(&version_file, SOUND_PACK_VERSION);
    }
}

/// Synthesize an unmistakable digital kitchen-timer piezo alarm burst:
/// 4 sharp high-pitched pulses (75ms ON / 55ms OFF) around 3150 Hz with odd piezo harmonics.
fn synthesize_kitchen_timer_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 22_050;
    const BASE_HZ: f64 = 3150.0;
    const PULSE_ON_S: f64 = 0.075;
    const PULSE_STEP_S: f64 = 0.130; // 75ms on + 55ms off
    const PULSES: usize = 4;
    const TOTAL_S: f64 = 0.62;

    let num_samples = (TOTAL_S * SAMPLE_RATE as f64).ceil() as usize;
    let mut pcm = vec![0.0_f64; num_samples];

    for p in 0..PULSES {
        let start_s = (p as f64) * PULSE_STEP_S;
        let start_idx = (start_s * SAMPLE_RATE as f64) as usize;
        let len = (PULSE_ON_S * SAMPLE_RATE as f64) as usize;

        for i in 0..len {
            let idx = start_idx + i;
            if idx >= num_samples {
                break;
            }
            let t = i as f64 / SAMPLE_RATE as f64;
            // Snappy 2ms attack/release to eliminate harsh DC clicks while staying piercing
            let attack = (t / 0.002).min(1.0);
            let release = ((PULSE_ON_S - t) / 0.003).clamp(0.0, 1.0);
            let env = attack * release;

            // Classic piezo buzzer: bright fundamental + strong 2nd & 3rd harmonics + slight soft clip
            let raw = 0.72 * (2.0 * PI * BASE_HZ * t).sin()
                + 0.28 * (2.0 * PI * (BASE_HZ * 2.0) * t).sin()
                + 0.35 * (2.0 * PI * (BASE_HZ * 3.0) * t).sin();
            let shaped = (raw * 1.2).tanh();
            pcm[idx] = shaped * env * 0.38;
        }
    }

    encode_pcm16_wav(&pcm, SAMPLE_RATE)
}

fn synthesize_chime_wav(notes: &[(f64, f64, f64)]) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 22_050;
    let total_sec = notes
        .iter()
        .map(|(_, s, d)| s + d)
        .fold(0.0_f64, f64::max)
        .max(0.1);
    let num_samples = (total_sec * SAMPLE_RATE as f64).ceil() as usize;
    let mut pcm = vec![0.0_f64; num_samples];

    for &(freq, start_s, dur_s) in notes {
        let start_idx = (start_s * SAMPLE_RATE as f64) as usize;
        let len = (dur_s * SAMPLE_RATE as f64) as usize;
        for i in 0..len {
            let idx = start_idx + i;
            if idx >= num_samples {
                break;
            }
            let t = i as f64 / SAMPLE_RATE as f64;
            let attack = (t / 0.010).min(1.0);
            let decay = (-t * 5.5 / dur_s.max(0.1)).exp();
            let env = attack * decay;
            let sample =
                0.76 * (2.0 * PI * freq * t).sin() + 0.24 * (2.0 * PI * freq * 2.0 * t).sin();
            pcm[idx] += sample * env * 0.55;
        }
    }

    encode_pcm16_wav(&pcm, SAMPLE_RATE)
}

fn encode_pcm16_wav(pcm: &[f64], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in pcm {
        let clamped = s.clamp(-0.98, 0.98);
        let i16_val = (clamped * i16::MAX as f64) as i16;
        out.extend_from_slice(&i16_val.to_le_bytes());
    }
    out
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

pub fn resolve_sound_file(kind: AlertKind, config: &Config, sounds_dir: &Path) -> Option<PathBuf> {
    let exts = ["wav", "ogg", "oga", "flac", "mp3"];
    let stem = kind.as_str();

    let custom = config.sound.custom_dir.trim();
    if !custom.is_empty() {
        let dir = expand_tilde(custom);
        for name in [stem, "alert"] {
            for ext in exts {
                let candidate = dir.join(format!("{name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let builtin = sounds_dir.join(format!("{stem}.wav"));
    if builtin.is_file() {
        return Some(builtin);
    }

    if let Some(home) = env::var_os("HOME") {
        let fallback = PathBuf::from(home).join(".config/sounds/system/startup.wav");
        if fallback.is_file() {
            return Some(fallback);
        }
    }

    None
}

/// Detect whether the desktop session is locked/away (hyprlock process check + loginctl fallback).
pub fn is_session_away(detect_lock: bool) -> bool {
    if let Ok(v) = env::var("TETHER_FORCE_AWAY") {
        match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => return true,
            "0" | "false" | "no" => return false,
            _ => {}
        }
    }

    if !detect_lock {
        return false;
    }

    if is_hyprlock_running() {
        return true;
    }

    if let Ok(session_id) = env::var("XDG_SESSION_ID") {
        let sid = session_id.trim();
        if !sid.is_empty() {
            if let Ok(out) = Command::new("loginctl")
                .args(["show-session", sid, "-p", "LockedHint", "--value"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            {
                if out.status.success() {
                    let val = String::from_utf8_lossy(&out.stdout);
                    if val.trim().eq_ignore_ascii_case("yes") {
                        return true;
                    }
                }
            }
        }
    }

    false
}

fn is_hyprlock_running() -> bool {
    let my_uid = unsafe { libc::geteuid() };
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::metadata(&path) {
            if meta.uid() != my_uid {
                continue;
            }
        }
        if let Ok(comm) = fs::read_to_string(path.join("comm")) {
            if comm.trim() == "hyprlock" {
                return true;
            }
        }
    }
    false
}

pub fn play_kind_sound_async(kind: AlertKind, config: &Config, sounds_dir: &Path) -> Option<u32> {
    if config.sound.muted || config.sound.volume <= 0.0 {
        return None;
    }
    let sound_path = resolve_sound_file(kind, config, sounds_dir)?;
    spawn_audio_async(&sound_path, config.sound.volume)
}

fn spawn_audio_async(path: &Path, volume: f64) -> Option<u32> {
    if env::var("TETHER_NO_AUDIO").as_deref() == Ok("1") {
        return None;
    }
    let vol = volume.clamp(0.0, 1.5);

    if let Ok(child) = Command::new("pw-play")
        .args(["--volume", &format!("{vol:.2}")])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        return Some(child.id());
    }

    let pa_vol = (vol.clamp(0.0, 1.0) * 65536.0).round() as u32;
    if let Ok(child) = Command::new("paplay")
        .args(["--volume", &pa_vol.to_string()])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        return Some(child.id());
    }

    Command::new("aplay")
        .arg("-q")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .map(|c| c.id())
}

fn spawn_notification_async(event: &AlertEvent) -> bool {
    if env::var("TETHER_NO_NOTIFY").as_deref() == Ok("1") {
        return false;
    }
    let urgency = match event.kind {
        AlertKind::Timer => "critical",
        AlertKind::Reminder | AlertKind::Pomodoro => "normal",
    };

    Command::new("notify-send")
        .args([
            "--app-name=Tether",
            &format!("--urgency={urgency}"),
            &event.title,
            &event.body,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn spawn_away_hook_async(cmd: &str, event: &AlertEvent) -> bool {
    Command::new("sh")
        .args(["-c", cmd])
        .env("TETHER_TITLE", &event.title)
        .env("TETHER_BODY", &event.body)
        .env("TETHER_KIND", event.kind.as_str())
        .env("TETHER_ALERT_ID", &event.alert_id)
        .env("TETHER_OVERDUE_MS", event.overdue_ms.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Dispatch an alert respecting DND policy, sound mute/volume, UI-client presence, and away hook.
/// When `has_ui_clients` is true, native `notify-send` is skipped so Quickshell's themed shaking
/// alert popup handles visual presentation without duplicate notifications.
pub fn dispatch_alert(
    event: &AlertEvent,
    dnd_active: bool,
    config: &Config,
    sounds_dir: &Path,
    has_ui_clients: bool,
) -> AlertOutcome {
    let visual_only = is_visual_only(event.kind, dnd_active, &config.dnd);
    let mut outcome = AlertOutcome {
        visual_only,
        ..Default::default()
    };

    if !visual_only {
        outcome.audio_pid = play_kind_sound_async(event.kind, config, sounds_dir);
        outcome.sound_played = outcome.audio_pid.is_some();
        if !has_ui_clients {
            outcome.notification_sent = spawn_notification_async(event);
        }
    }

    let away_detected = is_session_away(config.away.detect_lock);
    outcome.away_detected = away_detected;
    let away_cmd = config.away.on_away_alert_cmd.trim();
    if away_detected && !away_cmd.is_empty() && !visual_only {
        outcome.away_hook_triggered = spawn_away_hook_async(away_cmd, event);
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn dnd_policy_rules() {
        let default_dnd = DndConfig::default();
        assert!(!is_visual_only(AlertKind::Timer, false, &default_dnd));
        assert!(!is_visual_only(AlertKind::Reminder, false, &default_dnd));
        assert!(!is_visual_only(AlertKind::Pomodoro, false, &default_dnd));

        assert!(!is_visual_only(AlertKind::Timer, true, &default_dnd));
        assert!(!is_visual_only(AlertKind::Reminder, true, &default_dnd));
        assert!(is_visual_only(AlertKind::Pomodoro, true, &default_dnd));

        let strict = DndConfig {
            timers_alert: false,
            reminders_alert: false,
            pomodoro_visual_only: true,
        };
        assert!(is_visual_only(AlertKind::Timer, true, &strict));
        assert!(is_visual_only(AlertKind::Reminder, true, &strict));
    }

    #[test]
    fn builtin_wav_chimes_generated_with_valid_riff_header() {
        let dir = std::env::temp_dir().join(format!("tether-snd-test-{}", Uuid::now_v7()));
        ensure_builtin_sounds(&dir);

        for name in ["timer.wav", "reminder.wav", "pomodoro.wav"] {
            let bytes = fs::read(dir.join(name)).expect("chime exists");
            assert!(bytes.len() > 1000);
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WAVE");
        }

        let cfg = Config::default();
        let resolved = resolve_sound_file(AlertKind::Timer, &cfg, &dir).unwrap();
        assert_eq!(resolved, dir.join("timer.wav"));

        let _ = fs::remove_dir_all(&dir);
    }
}
