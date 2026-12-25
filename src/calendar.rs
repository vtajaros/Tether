use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::parser::{days_from_civil, days_in_month, LocalDateTime, TimeZone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickshellCalendarEvent {
    pub event_key: String,
    pub date_key: String,
    pub title: String,
    pub target_at_ms: i64,
    pub day_end_ms: i64,
}

/// Load silent countdown events from Quickshell's `calendar-events.json`.
/// Format: `{ "YYYY-MM-DD": ["Event title", ...], ... }`.
/// Returns an empty list if the file does not exist.
pub fn load_quickshell_calendar_events(
    path: &Path,
    include_holidays: bool,
    tz: &impl TimeZone,
) -> Result<Vec<QuickshellCalendarEvent>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_quickshell_calendar_json(&raw, include_holidays, tz)
}

pub fn parse_quickshell_calendar_json(
    raw: &str,
    include_holidays: bool,
    tz: &impl TimeZone,
) -> Result<Vec<QuickshellCalendarEvent>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let map: BTreeMap<String, Vec<String>> = serde_json::from_str(trimmed)
        .map_err(|e| format!("failed to parse calendar events JSON: {e}"))?;

    let mut out = Vec::new();
    for (date_key, titles) in map {
        let Some((year, month, day)) = parse_iso_date_key(&date_key) else {
            continue;
        };
        let midnight = LocalDateTime {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
        };
        let Ok(target_at_ms) = tz.to_epoch_ms(midnight) else {
            continue;
        };
        let Ok((_, day_end_ms)) = tz.next_day_at(midnight, 0, 0, 0) else {
            continue;
        };
        let norm_date = format!("{year:04}-{month:02}-{day:02}");
        for raw_title in titles {
            let title = raw_title.trim();
            if title.is_empty() {
                continue;
            }
            if !include_holidays && is_holiday_title(title) {
                continue;
            }
            out.push(QuickshellCalendarEvent {
                event_key: format!("cal:{norm_date}:{title}"),
                date_key: norm_date.clone(),
                title: title.to_string(),
                target_at_ms,
                day_end_ms,
            });
        }
    }

    out.sort_by(|a, b| {
        a.target_at_ms
            .cmp(&b.target_at_ms)
            .then_with(|| a.title.cmp(&b.title))
    });
    Ok(out)
}

fn is_holiday_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.starts_with("[holiday]")
}

fn parse_iso_date_key(key: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = key.trim().split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month: u32 = parts[1].parse().ok()?;
    let day: u32 = parts[2].parse().ok()?;
    if !(1970..=2999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    Some((year, month, day))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    pub uid: String,
    pub summary: String,
    pub start_at_ms: i64,
    pub all_day: bool,
}

/// Load and parse all `.ics` events from a file or directory (recursively for khal/vdirsyncer).
pub fn load_events_from_path(
    path: &Path,
    tz: &impl TimeZone,
) -> Result<Vec<CalendarEvent>, String> {
    if !path.exists() {
        return Err(format!("calendar path does not exist: {}", path.display()));
    }
    let mut events = Vec::new();
    if path.is_file() {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        events.extend(parse_ics(&content, tz));
    } else if path.is_dir() {
        collect_dir_ics(path, tz, &mut events)?;
    }
    Ok(events)
}

fn collect_dir_ics(
    dir: &Path,
    tz: &impl TimeZone,
    out: &mut Vec<CalendarEvent>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let _ = collect_dir_ics(&p, tz, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ics"))
            .unwrap_or(false)
        {
            if let Ok(content) = fs::read_to_string(&p) {
                out.extend(parse_ics(&content, tz));
            }
        }
    }
    Ok(())
}

/// Unfold RFC 5545 folded lines (CRLF/LF followed by a single space or tab).
fn unfold_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        lines.push(line.to_string());
    }
    lines
}

/// Parse VEVENT blocks from an RFC 5545 `.ics` string.
pub fn parse_ics(raw: &str, tz: &impl TimeZone) -> Vec<CalendarEvent> {
    let lines = unfold_lines(raw);
    let mut events = Vec::new();
    let mut in_event = false;
    let mut uid: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut dtstart: Option<(i64, bool)> = None;

    for line in lines {
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            in_event = true;
            uid = None;
            summary = None;
            dtstart = None;
            continue;
        }
        if upper == "END:VEVENT" {
            if in_event {
                if let (Some(u), Some((start_at_ms, all_day))) = (uid.take(), dtstart.take()) {
                    let s = summary.take().unwrap_or_else(|| "Calendar event".to_string());
                    events.push(CalendarEvent {
                        uid: u,
                        summary: unescape_ics_text(&s),
                        start_at_ms,
                        all_day,
                    });
                }
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }

        if let Some((prop, val)) = line.split_once(':') {
            let prop_upper = prop.to_ascii_uppercase();
            let prop_name = prop_upper.split(';').next().unwrap_or("");
            match prop_name {
                "UID" => {
                    let v = val.trim();
                    if !v.is_empty() {
                        uid = Some(v.to_string());
                    }
                }
                "SUMMARY" => {
                    let v = val.trim();
                    if !v.is_empty() {
                        summary = Some(v.to_string());
                    }
                }
                "DTSTART" => {
                    if let Some(parsed) = parse_ics_datetime(val.trim(), tz) {
                        dtstart = Some(parsed);
                    }
                }
                _ => {}
            }
        }
    }

    events
}

fn unescape_ics_text(s: &str) -> String {
    s.replace("\\n", " ")
        .replace("\\N", " ")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\")
}

/// Parse `YYYYMMDD`, `YYYYMMDDTHHMMSS`, or `YYYYMMDDTHHMMSSZ`.
fn parse_ics_datetime(val: &str, tz: &impl TimeZone) -> Option<(i64, bool)> {
    // All-day date: YYYYMMDD
    if val.len() == 8 && val.bytes().all(|b| b.is_ascii_digit()) {
        let y: i32 = val[0..4].parse().ok()?;
        let m: u32 = val[4..6].parse().ok()?;
        let d: u32 = val[6..8].parse().ok()?;
        let dt = LocalDateTime {
            year: y,
            month: m,
            day: d,
            hour: 9,
            minute: 0,
            second: 0,
        };
        return tz.to_epoch_ms(dt).ok().map(|ms| (ms, true));
    }

    let is_utc = val.ends_with('Z') || val.ends_with('z');
    let core = if is_utc { &val[..val.len() - 1] } else { val };
    if core.len() != 15 || core.as_bytes()[8] != b'T' {
        return None;
    }
    let y: i32 = core[0..4].parse().ok()?;
    let m: u32 = core[4..6].parse().ok()?;
    let d: u32 = core[6..8].parse().ok()?;
    let hh: u32 = core[9..11].parse().ok()?;
    let mm: u32 = core[11..13].parse().ok()?;
    let ss: u32 = core[13..15].parse().ok()?;

    if is_utc {
        let days = days_from_civil(y as i64, m as i64, d as i64);
        let secs = days * 86_400 + (hh as i64) * 3600 + (mm as i64) * 60 + (ss as i64);
        Some((secs * 1000, false))
    } else {
        let dt = LocalDateTime {
            year: y,
            month: m,
            day: d,
            hour: hh,
            minute: mm,
            second: ss,
        };
        tz.to_epoch_ms(dt).ok().map(|ms| (ms, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::FixedOffsetTz;

    #[test]
    fn parse_ics_utc_local_and_allday() {
        let tz = FixedOffsetTz { offset_secs: 0 };
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-1@example.com\r\n",
            "DTSTART:20261220T140000Z\r\n",
            "SUMMARY:Dentist\\, Dr.\r\n",
            "  Smith\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:evt-2@example.com\r\n",
            "DTSTART;VALUE=DATE:20261225\r\n",
            "SUMMARY:Christmas\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );

        let events = parse_ics(ics, &tz);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].uid, "evt-1@example.com");
        assert_eq!(events[0].summary, "Dentist, Dr. Smith");
        assert!(!events[0].all_day);
        let dt0 = tz.from_epoch_ms(events[0].start_at_ms);
        assert_eq!((dt0.year, dt0.month, dt0.day, dt0.hour), (2026, 12, 20, 14));

        assert_eq!(events[1].uid, "evt-2@example.com");
        assert_eq!(events[1].summary, "Christmas");
        assert!(events[1].all_day);
        let dt1 = tz.from_epoch_ms(events[1].start_at_ms);
        assert_eq!((dt1.year, dt1.month, dt1.day, dt1.hour), (2026, 12, 25, 9));
    }

    #[test]
    fn parse_quickshell_calendar_filters_holidays_and_targets_midnight() {
        let tz = FixedOffsetTz { offset_secs: 8 * 3600 };
        let raw = r#"{
            "2026-12-24": ["[Holiday] Christmas Eve"],
            "2027-01-13": ["Strat Python Exam", "  "],
            "2026-12-31": ["[Holiday] Last Day of the Year", "NYE Dinner"],
            "invalid-key": ["Ignored"]
        }"#;

        let personal = parse_quickshell_calendar_json(raw, false, &tz).expect("parse personal");
        assert_eq!(personal.len(), 2);
        assert_eq!(personal[0].title, "NYE Dinner");
        assert_eq!(personal[0].date_key, "2026-12-31");
        assert_eq!(personal[0].event_key, "cal:2026-12-31:NYE Dinner");
        let dt0 = tz.from_epoch_ms(personal[0].target_at_ms);
        assert_eq!((dt0.year, dt0.month, dt0.day, dt0.hour, dt0.minute), (2026, 12, 31, 0, 0));
        assert_eq!(personal[0].day_end_ms - personal[0].target_at_ms, 86_400_000);

        assert_eq!(personal[1].title, "Strat Python Exam");
        assert_eq!(personal[1].date_key, "2027-01-13");

        let with_holidays = parse_quickshell_calendar_json(raw, true, &tz).expect("parse all");
        assert_eq!(with_holidays.len(), 4);
    }
}
