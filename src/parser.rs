use serde::{Deserialize, Serialize};
use std::mem::MaybeUninit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u32,  // 1..=12
    pub day: u32,    // 1..=31
    pub hour: u32,   // 0..=23
    pub minute: u32, // 0..=59
    pub second: u32, // 0..=59
}

pub trait TimeZone {
    fn from_epoch_ms(&self, epoch_ms: i64) -> LocalDateTime;
    fn to_epoch_ms(&self, dt: LocalDateTime) -> Result<i64, String>;
    fn next_day_at(
        &self,
        base: LocalDateTime,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Result<(LocalDateTime, i64), String>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLocalTz;

impl TimeZone for SystemLocalTz {
    fn from_epoch_ms(&self, epoch_ms: i64) -> LocalDateTime {
        let secs = epoch_ms.div_euclid(1000) as libc::time_t;
        let mut tm = MaybeUninit::<libc::tm>::zeroed();
        let res = unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) };
        if res.is_null() {
            return FixedOffsetTz { offset_secs: 0 }.from_epoch_ms(epoch_ms);
        }
        let tm = unsafe { tm.assume_init() };
        LocalDateTime {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec.clamp(0, 59) as u32,
        }
    }

    fn to_epoch_ms(&self, dt: LocalDateTime) -> Result<i64, String> {
        let mut tm: libc::tm = unsafe { MaybeUninit::zeroed().assume_init() };
        tm.tm_year = dt.year - 1900;
        tm.tm_mon = (dt.month as i32) - 1;
        tm.tm_mday = dt.day as i32;
        tm.tm_hour = dt.hour as i32;
        tm.tm_min = dt.minute as i32;
        tm.tm_sec = dt.second as i32;
        tm.tm_isdst = -1;
        let secs = unsafe { libc::mktime(&mut tm) };
        if secs == -1 {
            return Err(format!("failed to resolve local datetime: {dt:?}"));
        }
        Ok((secs as i64) * 1000)
    }

    fn next_day_at(
        &self,
        base: LocalDateTime,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Result<(LocalDateTime, i64), String> {
        let mut tm: libc::tm = unsafe { MaybeUninit::zeroed().assume_init() };
        tm.tm_year = base.year - 1900;
        tm.tm_mon = (base.month as i32) - 1;
        tm.tm_mday = (base.day as i32) + 1;
        tm.tm_hour = hour as i32;
        tm.tm_min = minute as i32;
        tm.tm_sec = second as i32;
        tm.tm_isdst = -1;
        let secs = unsafe { libc::mktime(&mut tm) };
        if secs == -1 {
            return Err("failed to resolve next-day local datetime".to_string());
        }
        let resolved = LocalDateTime {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec.clamp(0, 59) as u32,
        };
        Ok((resolved, (secs as i64) * 1000))
    }
}

/// Deterministic fixed-offset timezone for unit tests (Howard Hinnant's civil calendar algorithm).
#[derive(Debug, Clone, Copy)]
pub struct FixedOffsetTz {
    pub offset_secs: i64,
}

impl FixedOffsetTz {
    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    fn civil_from_days(z: i64) -> (i32, u32, u32) {
        let z = z + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (y as i32, m as u32, d as u32)
    }
}

impl TimeZone for FixedOffsetTz {
    fn from_epoch_ms(&self, epoch_ms: i64) -> LocalDateTime {
        let local_secs = epoch_ms.div_euclid(1000) + self.offset_secs;
        let days = local_secs.div_euclid(86_400);
        let sod = local_secs.rem_euclid(86_400);
        let (year, month, day) = Self::civil_from_days(days);
        LocalDateTime {
            year,
            month,
            day,
            hour: (sod / 3600) as u32,
            minute: ((sod % 3600) / 60) as u32,
            second: (sod % 60) as u32,
        }
    }

    fn to_epoch_ms(&self, dt: LocalDateTime) -> Result<i64, String> {
        let days = Self::days_from_civil(dt.year as i64, dt.month as i64, dt.day as i64);
        let local_secs = days * 86_400
            + (dt.hour as i64) * 3600
            + (dt.minute as i64) * 60
            + (dt.second as i64);
        Ok((local_secs - self.offset_secs) * 1000)
    }

    fn next_day_at(
        &self,
        base: LocalDateTime,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Result<(LocalDateTime, i64), String> {
        let days = Self::days_from_civil(base.year as i64, base.month as i64, base.day as i64) + 1;
        let (year, month, day) = Self::civil_from_days(days);
        let dt = LocalDateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
        };
        let ms = self.to_epoch_ms(dt)?;
        Ok((dt, ms))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParsedIntent {
    Timer {
        duration_ms: i64,
        target_at_ms: i64,
        label: String,
    },
    Reminder {
        duration_ms: i64,
        target_at_ms: i64,
        label: String,
    },
    Pomodoro {
        focus_min: u32,
        break_min: u32,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseResult {
    pub intent: ParsedIntent,
    pub preview: String,
}

/// Parse natural-language input using system local timezone and explicit `now_ms`.
pub fn parse_input(input: &str, now_ms: i64) -> Result<ParseResult, String> {
    parse_input_with_tz(input, now_ms, &SystemLocalTz)
}

/// Parse natural-language input using an explicit timezone and explicit `now_ms`.
pub fn parse_input_with_tz(
    input: &str,
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("empty input".to_string());
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("empty input".to_string());
    }

    let first_lower = tokens[0].to_ascii_lowercase();
    match first_lower.as_str() {
        "remindme" | "remind" => {
            let mut idx = 1;
            if first_lower == "remind"
                && tokens
                    .get(idx)
                    .map(|t| t.eq_ignore_ascii_case("me"))
                    .unwrap_or(false)
            {
                idx += 1;
            }
            if idx >= tokens.len() {
                return Err("missing time or duration after 'remindme'".to_string());
            }
            let next_lower = tokens[idx].to_ascii_lowercase();
            if next_lower == "in" {
                parse_relative_reminder(&tokens[idx + 1..], now_ms, tz)
            } else if next_lower == "at" {
                parse_at_reminder(&tokens[idx + 1..], now_ms, tz)
            } else if next_lower == "tomorrow" || next_lower == "tmr" {
                parse_tomorrow_reminder(&tokens[idx + 1..], now_ms, tz)
            } else {
                parse_relative_reminder(&tokens[idx..], now_ms, tz)
            }
        }
        "in" => parse_relative_reminder(&tokens[1..], now_ms, tz),
        "at" => parse_at_reminder(&tokens[1..], now_ms, tz),
        "tomorrow" | "tmr" => parse_tomorrow_reminder(&tokens[1..], now_ms, tz),
        "timer" => {
            let mut idx = 1;
            if tokens
                .get(idx)
                .map(|t| t.eq_ignore_ascii_case("for"))
                .unwrap_or(false)
            {
                idx += 1;
            }
            parse_timer(&tokens[idx..], now_ms, tz)
        }
        "pomo" | "pomodoro" => parse_pomodoro(&tokens[1..]),
        _ => {
            if consume_duration(&tokens).is_ok() {
                parse_timer(&tokens, now_ms, tz)
            } else {
                Err(format!(
                    "unrecognized command '{}'; expected duration (5s, 5m, 1m5s), remindme, in, at, tomorrow, timer, or pomo",
                    tokens[0]
                ))
            }
        }
    }
}

fn parse_timer(tokens: &[&str], now_ms: i64, tz: &impl TimeZone) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err("missing duration for timer".to_string());
    }
    let (duration_ms, consumed) = consume_duration(tokens)?;
    let label = clean_label(&tokens[consumed..]);
    let target_at_ms = now_ms
        .checked_add(duration_ms)
        .ok_or_else(|| "timer duration overflow".to_string())?;
    let target_dt = tz.from_epoch_ms(target_at_ms);
    let dur_str = format_duration_human(duration_ms);
    let hhmm = format!("{:02}:{:02}", target_dt.hour, target_dt.minute);
    let preview = if label.is_empty() {
        format!("Timer {dur_str} ({hhmm})")
    } else {
        format!("Timer {dur_str} ({hhmm}) — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Timer {
            duration_ms,
            target_at_ms,
            label,
        },
        preview,
    })
}

fn parse_relative_reminder(
    tokens: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err("missing duration for reminder".to_string());
    }
    let (duration_ms, consumed) = consume_duration(tokens)?;
    let label = clean_label(&tokens[consumed..]);
    let target_at_ms = now_ms
        .checked_add(duration_ms)
        .ok_or_else(|| "reminder duration overflow".to_string())?;
    let target_dt = tz.from_epoch_ms(target_at_ms);
    let dur_str = format_duration_human(duration_ms);
    let hhmm = format!("{:02}:{:02}", target_dt.hour, target_dt.minute);
    let preview = if label.is_empty() {
        format!("Reminder in {dur_str} ({hhmm})")
    } else {
        format!("Reminder in {dur_str} ({hhmm}) — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Reminder {
            duration_ms,
            target_at_ms,
            label,
        },
        preview,
    })
}

fn parse_at_reminder(
    tokens: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err("missing clock time after 'at'".to_string());
    }
    let ((hour, minute), consumed) = consume_clock_time(tokens)?;
    let label = clean_label(&tokens[consumed..]);

    let now_dt = tz.from_epoch_ms(now_ms);
    let candidate_today = LocalDateTime {
        year: now_dt.year,
        month: now_dt.month,
        day: now_dt.day,
        hour,
        minute,
        second: 0,
    };
    let today_ms = tz.to_epoch_ms(candidate_today)?;

    let (target_at_ms, rolled_tomorrow) = if today_ms <= now_ms {
        let (_, tomorrow_ms) = tz.next_day_at(now_dt, hour, minute, 0)?;
        (tomorrow_ms, true)
    } else {
        (today_ms, false)
    };

    let duration_ms = (target_at_ms - now_ms).max(0);
    let hhmm = format!("{hour:02}:{minute:02}");
    let when = if rolled_tomorrow {
        format!("tomorrow at {hhmm}")
    } else {
        format!("at {hhmm}")
    };
    let preview = if label.is_empty() {
        format!("Reminder {when}")
    } else {
        format!("Reminder {when} — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Reminder {
            duration_ms,
            target_at_ms,
            label,
        },
        preview,
    })
}

fn parse_tomorrow_reminder(
    tokens: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err("missing clock time after 'tomorrow'".to_string());
    }
    let mut idx = 0;
    if tokens[0].eq_ignore_ascii_case("at") {
        idx = 1;
    }
    if idx >= tokens.len() {
        return Err("missing clock time after 'tomorrow at'".to_string());
    }
    let ((hour, minute), consumed) = consume_clock_time(&tokens[idx..])?;
    let label = clean_label(&tokens[idx + consumed..]);

    let now_dt = tz.from_epoch_ms(now_ms);
    let (_, target_at_ms) = tz.next_day_at(now_dt, hour, minute, 0)?;
    let duration_ms = (target_at_ms - now_ms).max(0);

    let hhmm = format!("{hour:02}:{minute:02}");
    let preview = if label.is_empty() {
        format!("Reminder tomorrow at {hhmm}")
    } else {
        format!("Reminder tomorrow at {hhmm} — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Reminder {
            duration_ms,
            target_at_ms,
            label,
        },
        preview,
    })
}

fn parse_pomodoro(tokens: &[&str]) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err("missing pomodoro cadence (expected e.g. 'pomo 25/5' or 'pomo 50/10')".to_string());
    }
    let cadence = tokens[0];
    let (focus_str, break_str) = cadence
        .split_once('/')
        .ok_or_else(|| format!("invalid pomodoro cadence '{cadence}'; expected <focus>/<break> like 25/5"))?;

    let focus_min: u32 = focus_str
        .parse()
        .map_err(|_| format!("invalid pomodoro focus minutes '{focus_str}'"))?;
    let break_min: u32 = break_str
        .parse()
        .map_err(|_| format!("invalid pomodoro break minutes '{break_str}'"))?;

    if focus_min == 0 || break_min == 0 || focus_min > 360 || break_min > 180 {
        return Err(format!(
            "pomodoro cadence {focus_min}/{break_min} out of valid range"
        ));
    }

    let label = clean_label(&tokens[1..]);
    let preview = if label.is_empty() {
        format!("Pomodoro {focus_min}/{break_min}")
    } else {
        format!("Pomodoro {focus_min}/{break_min} — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Pomodoro {
            focus_min,
            break_min,
            label,
        },
        preview,
    })
}

fn clean_label(tokens: &[&str]) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    let mut slice = tokens;
    if slice.len() > 1 && slice[0].eq_ignore_ascii_case("to") {
        // Keep natural phrasing intact unless leading separator like '-' or '--'
        return slice.join(" ");
    }
    if matches!(slice[0], "-" | "—" | "--") {
        slice = &slice[1..];
    }
    slice.join(" ")
}

/// Parse a standalone positive duration string such as `"5m"`, `"1h30m"`, `"1h 15m"`, `"45s"`.
pub fn parse_duration_str(s: &str) -> Result<i64, String> {
    let tokens: Vec<&str> = s.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("empty duration".to_string());
    }
    let (ms, consumed) = consume_duration(&tokens)?;
    if consumed != tokens.len() {
        return Err(format!(
            "unexpected trailing token '{}' in duration '{s}'",
            tokens[consumed]
        ));
    }
    Ok(ms)
}

/// Parse a signed adjustment duration such as `"+1m"`, `"-1m"`, `"+5m"`, `"-30s"`.
pub fn parse_signed_duration_str(s: &str) -> Result<i64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("empty duration delta".to_string());
    }
    let (sign, rest) = if let Some(r) = trimmed.strip_prefix('+') {
        (1_i64, r.trim())
    } else if let Some(r) = trimmed.strip_prefix('-') {
        (-1_i64, r.trim())
    } else {
        (1_i64, trimmed)
    };
    let mag = parse_duration_str(rest)?;
    mag.checked_mul(sign)
        .ok_or_else(|| "duration delta overflow".to_string())
}

/// Consume one or more duration components from the start of `tokens`.
/// Supports compact (`1h30m`, `45s`, `10m`) and space-separated (`10 min`, `1h 15m`, `1 hour 30 mins`).
fn consume_duration(tokens: &[&str]) -> Result<(i64, usize), String> {
    let mut idx = 0;
    let mut total_ms: i64 = 0;

    while idx < tokens.len() {
        // Case 1: compact token like "1h30m", "10m", "45s"
        if let Some(ms) = try_parse_compact_duration(tokens[idx])? {
            total_ms = total_ms
                .checked_add(ms)
                .ok_or_else(|| "duration overflow".to_string())?;
            idx += 1;
            continue;
        }

        // Case 2: "<number> <unit>" pair like "10 min", "1 hour", "45 seconds"
        if idx + 1 < tokens.len() {
            if let Ok(num) = tokens[idx].parse::<i64>() {
                if let Some(unit_ms) = unit_to_ms(tokens[idx + 1]) {
                    if num < 0 {
                        return Err(format!("negative duration value '{}'", tokens[idx]));
                    }
                    let part = num
                        .checked_mul(unit_ms)
                        .ok_or_else(|| "duration overflow".to_string())?;
                    total_ms = total_ms
                        .checked_add(part)
                        .ok_or_else(|| "duration overflow".to_string())?;
                    idx += 2;
                    continue;
                }
            }
        }

        break;
    }

    if idx == 0 {
        return Err(format!("invalid duration starting at '{}'", tokens[0]));
    }
    if total_ms <= 0 {
        return Err("duration must be greater than zero".to_string());
    }
    Ok((total_ms, idx))
}

/// Try to parse a single token as compact duration (e.g. `10m`, `1h30m`, `45s`, `1h30m15s`).
/// Returns `Ok(Some(ms))` if valid, `Ok(None)` if token is not a compact duration, `Err` on overflow.
fn try_parse_compact_duration(token: &str) -> Result<Option<i64>, String> {
    let bytes = token.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return Ok(None);
    }

    let mut pos = 0;
    let mut total_ms: i64 = 0;
    let mut parts = 0;

    while pos < bytes.len() {
        let num_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == num_start || pos == bytes.len() {
            // Bare number or trailing digits without unit -> not a compact duration token
            return Ok(None);
        }
        let num_str = &token[num_start..pos];
        let unit_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
            pos += 1;
        }
        if pos == unit_start {
            return Ok(None);
        }
        let unit_str = &token[unit_start..pos];
        let unit_ms = match unit_to_ms(unit_str) {
            Some(u) => u,
            None => return Ok(None),
        };
        let num: i64 = match num_str.parse() {
            Ok(n) => n,
            Err(_) => return Err(format!("duration value overflow in '{token}'")),
        };
        let part = num
            .checked_mul(unit_ms)
            .ok_or_else(|| format!("duration overflow in '{token}'"))?;
        total_ms = total_ms
            .checked_add(part)
            .ok_or_else(|| format!("duration overflow in '{token}'"))?;
        parts += 1;
    }

    if parts == 0 {
        Ok(None)
    } else {
        Ok(Some(total_ms))
    }
}

fn unit_to_ms(unit: &str) -> Option<i64> {
    match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1_000),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(60_000),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(3_600_000),
        "d" | "day" | "days" => Some(86_400_000),
        _ => None,
    }
}

/// Consume a clock time like `15:30`, `3:30pm`, `3:30 pm`, `9am`, `9 am`, `12pm`, `12am`.
fn consume_clock_time(tokens: &[&str]) -> Result<((u32, u32), usize), String> {
    if tokens.is_empty() {
        return Err("missing clock time".to_string());
    }

    let raw = tokens[0].to_ascii_lowercase();
    let mut consumed = 1;

    // Check attached am/pm suffix or trailing am/pm token
    let (core, meridiem) = if let Some(r) = raw.strip_suffix("am") {
        (r, Some("am"))
    } else if let Some(r) = raw.strip_suffix("pm") {
        (r, Some("pm"))
    } else if tokens.len() >= 2
        && (tokens[1].eq_ignore_ascii_case("am") || tokens[1].eq_ignore_ascii_case("pm"))
    {
        consumed = 2;
        (
            raw.as_str(),
            if tokens[1].eq_ignore_ascii_case("am") {
                Some("am")
            } else {
                Some("pm")
            },
        )
    } else {
        (raw.as_str(), None)
    };

    let (hour_raw, minute) = if let Some((h_str, m_str)) = core.split_once(':') {
        if h_str.is_empty() || m_str.len() != 2 || !m_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid clock time '{}'", tokens[0]));
        }
        let h: u32 = h_str
            .parse()
            .map_err(|_| format!("invalid hour in '{}'", tokens[0]))?;
        let m: u32 = m_str
            .parse()
            .map_err(|_| format!("invalid minute in '{}'", tokens[0]))?;
        (h, m)
    } else if meridiem.is_some() {
        if core.is_empty() || !core.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid clock time '{}'", tokens[0]));
        }
        let h: u32 = core
            .parse()
            .map_err(|_| format!("invalid hour in '{}'", tokens[0]))?;
        (h, 0)
    } else {
        return Err(format!(
            "invalid clock time '{}' (expected HH:MM or Ham/Hpm)",
            tokens[0]
        ));
    };

    if minute > 59 {
        return Err(format!("invalid minute {minute} in '{}'", tokens[0]));
    }

    let hour_24 = match meridiem {
        Some("am") => {
            if hour_raw == 0 || hour_raw > 12 {
                return Err(format!("invalid 12-hour clock time '{}'", tokens[0]));
            }
            if hour_raw == 12 {
                0
            } else {
                hour_raw
            }
        }
        Some("pm") => {
            if hour_raw == 0 || hour_raw > 12 {
                return Err(format!("invalid 12-hour clock time '{}'", tokens[0]));
            }
            if hour_raw == 12 {
                12
            } else {
                hour_raw + 12
            }
        }
        None => {
            if hour_raw > 23 {
                return Err(format!("invalid 24-hour clock time '{}'", tokens[0]));
            }
            hour_raw
        }
        _ => unreachable!(),
    };

    Ok(((hour_24, minute), consumed))
}

pub fn format_duration_human(duration_ms: i64) -> String {
    let total_secs = (duration_ms.max(0) + 500) / 1000;
    let days = total_secs / 86_400;
    let rem = total_secs % 86_400;
    let hours = rem / 3_600;
    let rem = rem % 3_600;
    let mins = rem / 60;
    let secs = rem % 60;

    let non_zero = (days > 0) as u8 + (hours > 0) as u8 + (mins > 0) as u8 + (secs > 0) as u8;
    if non_zero == 0 {
        return "0 sec".to_string();
    }
    if non_zero == 1 {
        if days > 0 {
            return if days == 1 {
                "1 day".to_string()
            } else {
                format!("{days} days")
            };
        }
        if hours > 0 {
            return format!("{hours}h");
        }
        if mins > 0 {
            return format!("{mins} min");
        }
        return format!("{secs} sec");
    }

    let mut parts = Vec::with_capacity(4);
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if secs > 0 {
        parts.push(format!("{secs}s"));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz_utc() -> FixedOffsetTz {
        FixedOffsetTz { offset_secs: 0 }
    }

    fn tz_plus8() -> FixedOffsetTz {
        FixedOffsetTz {
            offset_secs: 8 * 3600,
        }
    }

    fn ms(tz: &FixedOffsetTz, y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        tz.to_epoch_ms(LocalDateTime {
            year: y,
            month: mo,
            day: d,
            hour: h,
            minute: mi,
            second: s,
        })
        .unwrap()
    }

    #[test]
    fn parse_remindme_variants() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 14, 22, 0);

        let r1 = parse_input_with_tz("remindme 10 min tea", now, &tz).unwrap();
        assert_eq!(
            r1.intent,
            ParsedIntent::Reminder {
                duration_ms: 10 * 60_000,
                target_at_ms: now + 10 * 60_000,
                label: "tea".to_string(),
            }
        );
        assert_eq!(r1.preview, "Reminder in 10 min (14:32) — tea");

        let r2 = parse_input_with_tz("remind 10m tea", now, &tz).unwrap();
        assert_eq!(r2.intent, r1.intent);

        let r3 = parse_input_with_tz("remind me 10m tea", now, &tz).unwrap();
        assert_eq!(r3.intent, r1.intent);

        let r4 = parse_input_with_tz("remindme 1h30m stretch", now, &tz).unwrap();
        assert_eq!(
            r4.intent,
            ParsedIntent::Reminder {
                duration_ms: 90 * 60_000,
                target_at_ms: now + 90 * 60_000,
                label: "stretch".to_string(),
            }
        );
        assert_eq!(r4.preview, "Reminder in 1h 30m (15:52) — stretch");
    }

    #[test]
    fn parse_in_variants() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 10, 0, 0);

        let r1 = parse_input_with_tz("in 2h call mom", now, &tz).unwrap();
        assert_eq!(
            r1.intent,
            ParsedIntent::Reminder {
                duration_ms: 2 * 3_600_000,
                target_at_ms: now + 2 * 3_600_000,
                label: "call mom".to_string(),
            }
        );
        assert_eq!(r1.preview, "Reminder in 2h (12:00) — call mom");

        let r2 = parse_input_with_tz("in 45s check kettle", now, &tz).unwrap();
        assert_eq!(
            r2.intent,
            ParsedIntent::Reminder {
                duration_ms: 45_000,
                target_at_ms: now + 45_000,
                label: "check kettle".to_string(),
            }
        );
        assert_eq!(r2.preview, "Reminder in 45 sec (10:00) — check kettle");
    }

    #[test]
    fn parse_at_same_day_and_rollover() {
        let tz = tz_plus8();
        let now = ms(&tz, 2026, 12, 7, 14, 0, 0);

        // Same day 24h
        let r1 = parse_input_with_tz("at 15:30 standup", now, &tz).unwrap();
        assert_eq!(
            r1.intent,
            ParsedIntent::Reminder {
                duration_ms: 90 * 60_000,
                target_at_ms: ms(&tz, 2026, 12, 7, 15, 30, 0),
                label: "standup".to_string(),
            }
        );
        assert_eq!(r1.preview, "Reminder at 15:30 — standup");

        // Same day 12h pm
        let r2 = parse_input_with_tz("at 3:30pm standup", now, &tz).unwrap();
        assert_eq!(r2.intent, r1.intent);

        // Same day 12h with space before pm
        let r2b = parse_input_with_tz("at 3:30 pm standup", now, &tz).unwrap();
        assert_eq!(r2b.intent, r1.intent);

        // Already passed today -> rolls over to tomorrow
        let r3 = parse_input_with_tz("at 9am", now, &tz).unwrap();
        assert_eq!(
            r3.intent,
            ParsedIntent::Reminder {
                duration_ms: 19 * 3_600_000,
                target_at_ms: ms(&tz, 2026, 12, 8, 9, 0, 0),
                label: String::new(),
            }
        );
        assert_eq!(r3.preview, "Reminder tomorrow at 09:00");

        // Exact current time also rolls over to tomorrow
        let r4 = parse_input_with_tz("at 14:00 check", now, &tz).unwrap();
        assert_eq!(
            r4.intent,
            ParsedIntent::Reminder {
                duration_ms: 24 * 3_600_000,
                target_at_ms: ms(&tz, 2026, 12, 8, 14, 0, 0),
                label: "check".to_string(),
            }
        );
    }

    #[test]
    fn parse_midnight_and_noon_edge_cases() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 31, 10, 0, 0);

        // 12pm = 12:00 noon today
        let noon = parse_input_with_tz("at 12pm lunch", now, &tz).unwrap();
        assert_eq!(
            noon.intent,
            ParsedIntent::Reminder {
                duration_ms: 2 * 3_600_000,
                target_at_ms: ms(&tz, 2026, 12, 31, 12, 0, 0),
                label: "lunch".to_string(),
            }
        );

        // 12:30pm = 12:30 today
        let noon30 = parse_input_with_tz("at 12:30pm sync", now, &tz).unwrap();
        assert_eq!(
            noon30.intent,
            ParsedIntent::Reminder {
                duration_ms: 150 * 60_000,
                target_at_ms: ms(&tz, 2026, 12, 31, 12, 30, 0),
                label: "sync".to_string(),
            }
        );

        // 12am = 00:00 -> already passed at 10:00 on Dec 31 -> rolls over to Jan 1, 2027 00:00!
        let midnight = parse_input_with_tz("at 12am new year", now, &tz).unwrap();
        assert_eq!(
            midnight.intent,
            ParsedIntent::Reminder {
                duration_ms: 14 * 3_600_000,
                target_at_ms: ms(&tz, 2027, 1, 1, 0, 0, 0),
                label: "new year".to_string(),
            }
        );
        assert_eq!(midnight.preview, "Reminder tomorrow at 00:00 — new year");

        // 12:15am at 00:05 stays same day
        let early = ms(&tz, 2026, 12, 7, 0, 5, 0);
        let r_early = parse_input_with_tz("at 12:15am backup", early, &tz).unwrap();
        assert_eq!(
            r_early.intent,
            ParsedIntent::Reminder {
                duration_ms: 10 * 60_000,
                target_at_ms: ms(&tz, 2026, 12, 7, 0, 15, 0),
                label: "backup".to_string(),
            }
        );
    }

    #[test]
    fn parse_tomorrow_variants() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 20, 0, 0);

        let r1 = parse_input_with_tz("tomorrow 9am pay rent", now, &tz).unwrap();
        assert_eq!(
            r1.intent,
            ParsedIntent::Reminder {
                duration_ms: 13 * 3_600_000,
                target_at_ms: ms(&tz, 2026, 12, 8, 9, 0, 0),
                label: "pay rent".to_string(),
            }
        );
        assert_eq!(r1.preview, "Reminder tomorrow at 09:00 — pay rent");

        let r2 = parse_input_with_tz("tomorrow at 14:00 dentist", now, &tz).unwrap();
        assert_eq!(
            r2.intent,
            ParsedIntent::Reminder {
                duration_ms: 18 * 3_600_000,
                target_at_ms: ms(&tz, 2026, 12, 8, 14, 0, 0),
                label: "dentist".to_string(),
            }
        );
        assert_eq!(r2.preview, "Reminder tomorrow at 14:00 — dentist");
    }

    #[test]
    fn parse_timer_variants() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 14, 0, 0);

        let t1 = parse_input_with_tz("timer 25m", now, &tz).unwrap();
        assert_eq!(
            t1.intent,
            ParsedIntent::Timer {
                duration_ms: 25 * 60_000,
                target_at_ms: now + 25 * 60_000,
                label: String::new(),
            }
        );
        assert_eq!(t1.preview, "Timer 25 min (14:25)");

        let t2 = parse_input_with_tz("timer 5 min eggs", now, &tz).unwrap();
        assert_eq!(
            t2.intent,
            ParsedIntent::Timer {
                duration_ms: 5 * 60_000,
                target_at_ms: now + 5 * 60_000,
                label: "eggs".to_string(),
            }
        );
        assert_eq!(t2.preview, "Timer 5 min (14:05) — eggs");

        let t3 = parse_input_with_tz("timer 1h 15m roast", now, &tz).unwrap();
        assert_eq!(
            t3.intent,
            ParsedIntent::Timer {
                duration_ms: 75 * 60_000,
                target_at_ms: now + 75 * 60_000,
                label: "roast".to_string(),
            }
        );
        assert_eq!(t3.preview, "Timer 1h 15m (15:15) — roast");

        // Compound with seconds and numeric token in label
        let t4 = parse_input_with_tz("timer 1h30m20s 2nd batch", now, &tz).unwrap();
        assert_eq!(
            t4.intent,
            ParsedIntent::Timer {
                duration_ms: (90 * 60 + 20) * 1000,
                target_at_ms: now + (90 * 60 + 20) * 1000,
                label: "2nd batch".to_string(),
            }
        );

        // Bare standardized duration shorthands (no "timer" prefix required)
        let b1 = parse_input_with_tz("5s", now, &tz).unwrap();
        assert_eq!(
            b1.intent,
            ParsedIntent::Timer {
                duration_ms: 5_000,
                target_at_ms: now + 5_000,
                label: String::new(),
            }
        );
        assert_eq!(b1.preview, "Timer 5 sec (14:00)");

        let b2 = parse_input_with_tz("5m optional label here", now, &tz).unwrap();
        assert_eq!(
            b2.intent,
            ParsedIntent::Timer {
                duration_ms: 5 * 60_000,
                target_at_ms: now + 5 * 60_000,
                label: "optional label here".to_string(),
            }
        );
        assert_eq!(b2.preview, "Timer 5 min (14:05) — optional label here");

        let b3 = parse_input_with_tz("1m5s", now, &tz).unwrap();
        assert_eq!(
            b3.intent,
            ParsedIntent::Timer {
                duration_ms: 65_000,
                target_at_ms: now + 65_000,
                label: String::new(),
            }
        );
        assert_eq!(b3.preview, "Timer 1m 5s (14:01)");

        // Unitless bare number must still fail so app/calc searches aren't hijacked
        assert!(parse_input_with_tz("5", now, &tz).is_err());
    }

    #[test]
    fn parse_pomodoro_variants() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 14, 0, 0);

        let p1 = parse_input_with_tz("pomo 50/10", now, &tz).unwrap();
        assert_eq!(
            p1.intent,
            ParsedIntent::Pomodoro {
                focus_min: 50,
                break_min: 10,
                label: String::new(),
            }
        );
        assert_eq!(p1.preview, "Pomodoro 50/10");

        let p2 = parse_input_with_tz("pomo 25/5 write docs", now, &tz).unwrap();
        assert_eq!(
            p2.intent,
            ParsedIntent::Pomodoro {
                focus_min: 25,
                break_min: 5,
                label: "write docs".to_string(),
            }
        );
        assert_eq!(p2.preview, "Pomodoro 25/5 — write docs");
    }

    #[test]
    fn parse_malformed_inputs_fail_cleanly() {
        let tz = tz_utc();
        let now = ms(&tz, 2026, 12, 7, 14, 0, 0);

        for bad in [
            "",
            "   ",
            "unknown 10m",
            "timer",
            "timer 0m",
            "timer eggs",
            "remindme",
            "in foo",
            "at",
            "at 25:00",
            "at 15:60",
            "at 13pm",
            "at 0am",
            "at 9:5",
            "tomorrow",
            "tomorrow at",
            "tomorrow invalid",
            "pomo",
            "pomo 25",
            "pomo 0/5",
            "pomo 25/0",
            "pomo abc/def",
        ] {
            assert!(
                parse_input_with_tz(bad, now, &tz).is_err(),
                "expected error for malformed input: {bad:?}"
            );
        }
    }

    #[test]
    fn signed_and_unsigned_duration_helpers() {
        assert_eq!(parse_duration_str("5m").unwrap(), 300_000);
        assert_eq!(parse_duration_str("1h 15m").unwrap(), 4_500_000);
        assert_eq!(parse_signed_duration_str("+1m").unwrap(), 60_000);
        assert_eq!(parse_signed_duration_str("-1m").unwrap(), -60_000);
        assert_eq!(parse_signed_duration_str("+5m").unwrap(), 300_000);
        assert!(parse_duration_str("0s").is_err());
        assert!(parse_duration_str("5m extra").is_err());
    }

    #[test]
    fn system_local_tz_roundtrip() {
        let now = 1_765_100_000_000_i64;
        let res = parse_input("timer 10m tea", now).expect("system tz parse");
        match res.intent {
            ParsedIntent::Timer {
                duration_ms,
                target_at_ms,
                label,
            } => {
                assert_eq!(duration_ms, 600_000);
                assert_eq!(target_at_ms, now + 600_000);
                assert_eq!(label, "tea");
            }
            _ => panic!("expected timer intent"),
        }
    }
}
