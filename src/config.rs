use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AutoOpen {
    Never,
    OnAlert,
    PomodoroOnly,
}

impl Default for AutoOpen {
    fn default() -> Self {
        Self::Never
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DndConfig {
    pub timers_alert: bool,
    pub reminders_alert: bool,
    pub pomodoro_visual_only: bool,
}

impl Default for DndConfig {
    fn default() -> Self {
        Self {
            timers_alert: true,
            reminders_alert: true,
            pomodoro_visual_only: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AwayConfig {
    pub detect_lock: bool,
    pub on_away_alert_cmd: String,
}

impl Default for AwayConfig {
    fn default() -> Self {
        Self {
            detect_lock: true,
            on_away_alert_cmd: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SoundConfig {
    pub muted: bool,
    pub volume: f64,
    pub custom_dir: String,
    pub scheduled_chime: bool,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 0.45,
            custom_dir: String::new(),
            scheduled_chime: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CalendarConfig {
    pub enabled: bool,
    pub paths: Vec<String>,
    pub lead_minutes: u32,
    pub lookahead_days: u32,
    pub events_json_path: String,
    pub include_holidays: bool,
    pub max_events: usize,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            paths: Vec::new(),
            lead_minutes: 10,
            lookahead_days: 7,
            events_json_path: "~/.config/quickshell/data/calendar-events.json".to_string(),
            include_holidays: false,
            max_events: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub presets_minutes: Vec<u32>,
    pub auto_open: AutoOpen,
    pub dnd: DndConfig,
    pub away: AwayConfig,
    pub sound: SoundConfig,
    pub calendar: CalendarConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            presets_minutes: vec![5, 10, 15, 25, 30, 60],
            auto_open: AutoOpen::Never,
            dnd: DndConfig::default(),
            away: AwayConfig::default(),
            sound: SoundConfig::default(),
            calendar: CalendarConfig::default(),
        }
    }
}

const DEFAULT_CONFIG_TOML: &str = r#"# Tether configuration
# Auto-generated on first launch; edit freely — Tether will never overwrite this file.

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
"#;

impl Config {
    /// Load configuration from `path`. If missing, write default config without overwriting existing files.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create config dir {}: {e}", parent.display()))?;
            }
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut f) => {
                    f.write_all(DEFAULT_CONFIG_TOML.as_bytes()).map_err(|e| {
                        format!("failed to write default config {}: {e}", path.display())
                    })?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(format!(
                        "failed to create default config {}: {e}",
                        path.display()
                    ));
                }
            }
        }

        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read config {}: {e}", path.display()))?;
        toml::from_str::<Config>(&raw)
            .map_err(|e| format!("failed to parse config {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toml_parses_to_default_struct() {
        let parsed: Config = toml::from_str(DEFAULT_CONFIG_TOML).expect("valid default toml");
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn load_or_create_does_not_overwrite_existing() {
        let dir = std::env::temp_dir().join(format!("tether-cfg-test-{}", uuid::Uuid::now_v7()));
        let path = dir.join("config.toml");

        let cfg = Config::load_or_create(&path).expect("creates default");
        assert_eq!(cfg.presets_minutes, vec![5, 10, 15, 25, 30, 60]);

        fs::write(&path, "presets_minutes = [1, 2]\n").expect("edit config");
        let reloaded = Config::load_or_create(&path).expect("reloads edited");
        assert_eq!(reloaded.presets_minutes, vec![1, 2]);
        assert_eq!(reloaded.sound.volume, 0.45);

        let _ = fs::remove_dir_all(&dir);
    }
}
