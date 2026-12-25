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

pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub(crate) fn civil_from_days(z: i64) -> (i32, u32, u32) {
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

/// Returns ISO weekday 0 = Monday .. 6 = Sunday.
pub(crate) fn weekday_of(year: i32, month: u32, day: u32) -> u8 {
    // 1970-01-01 (days = 0) was Thursday (3 in 0=Mon..6=Sun)
    let days = days_from_civil(year as i64, month as i64, day as i64);
    (days + 3).rem_euclid(7) as u8
}

pub(crate) fn add_days_civil(year: i32, month: u32, day: u32, delta_days: i64) -> (i32, u32, u32) {
    let days = days_from_civil(year as i64, month as i64, day as i64) + delta_days;
    civil_from_days(days)
}

pub(crate) fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

impl FixedOffsetTz {
    fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        days_from_civil(y, m, d)
    }

    fn civil_from_days(z: i64) -> (i32, u32, u32) {
        civil_from_days(z)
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
#[serde(tag = "rule_kind", rename_all = "snake_case")]
pub enum RecurrenceRule {
    Daily {
        hour: u32,
        minute: u32,
    },
    Weekly {
        /// 0 = Monday .. 6 = Sunday
        weekdays: Vec<u8>,
        hour: u32,
        minute: u32,
    },
    Monthly {
        /// 1..=31 (clamped to last day of month)
        day: u32,
        hour: u32,
        minute: u32,
    },
    Interval {
        interval_ms: i64,
    },
}

impl RecurrenceRule {
    /// Compute the next fire timestamp strictly greater than `after_ms`.
    pub fn next_occurrence_ms(&self, after_ms: i64, tz: &impl TimeZone) -> Result<i64, String> {
        match self {
            RecurrenceRule::Daily { hour, minute } => {
                let dt = tz.from_epoch_ms(after_ms);
                let cand = LocalDateTime {
                    year: dt.year,
                    month: dt.month,
                    day: dt.day,
                    hour: *hour,
                    minute: *minute,
                    second: 0,
                };
                let today_ms = tz.to_epoch_ms(cand)?;
                if today_ms > after_ms {
                    Ok(today_ms)
                } else {
                    let (_, next_ms) = tz.next_day_at(dt, *hour, *minute, 0)?;
                    Ok(next_ms)
                }
            }
            RecurrenceRule::Weekly {
                weekdays,
                hour,
                minute,
            } => {
                if weekdays.is_empty() {
                    return Err("weekly recurrence requires at least one weekday".to_string());
                }
                let dt = tz.from_epoch_ms(after_ms);
                for offset in 0..=7_i64 {
                    let (y, m, d) = add_days_civil(dt.year, dt.month, dt.day, offset);
                    let wd = weekday_of(y, m, d);
                    if weekdays.contains(&wd) {
                        let cand = LocalDateTime {
                            year: y,
                            month: m,
                            day: d,
                            hour: *hour,
                            minute: *minute,
                            second: 0,
                        };
                        let ms = tz.to_epoch_ms(cand)?;
                        if ms > after_ms {
                            return Ok(ms);
                        }
                    }
                }
                Err("failed to compute next weekly occurrence".to_string())
            }
            RecurrenceRule::Monthly { day, hour, minute } => {
                let dt = tz.from_epoch_ms(after_ms);
                let mut y = dt.year;
                let mut m = dt.month;
                for _ in 0..=24 {
                    let max_d = days_in_month(y, m);
                    let actual_d = (*day).min(max_d).max(1);
                    let cand = LocalDateTime {
                        year: y,
                        month: m,
                        day: actual_d,
                        hour: *hour,
                        minute: *minute,
                        second: 0,
                    };
                    let ms = tz.to_epoch_ms(cand)?;
                    if ms > after_ms {
                        return Ok(ms);
                    }
                    if m == 12 {
                        y += 1;
                        m = 1;
                    } else {
                        m += 1;
                    }
                }
                Err("failed to compute next monthly occurrence".to_string())
            }
            RecurrenceRule::Interval { interval_ms } => {
                if *interval_ms <= 0 {
                    return Err("interval must be greater than zero".to_string());
                }
                after_ms
                    .checked_add(*interval_ms)
                    .ok_or_else(|| "interval overflow".to_string())
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            RecurrenceRule::Daily { hour, minute } => format!("Daily at {hour:02}:{minute:02}"),
            RecurrenceRule::Weekly {
                weekdays,
                hour,
                minute,
            } => {
                let names: Vec<&str> = weekdays.iter().map(|d| weekday_short(*d)).collect();
                format!("Weekly {} at {hour:02}:{minute:02}", names.join(","))
            }
            RecurrenceRule::Monthly { day, hour, minute } => {
                format!("Monthly day {day} at {hour:02}:{minute:02}")
            }
            RecurrenceRule::Interval { interval_ms } => {
                format!("Every {}", format_duration_human(*interval_ms))
            }
        }
    }
}

fn weekday_short(wd: u8) -> &'static str {
    match wd {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        6 => "Sun",
        _ => "?",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManageAction {
    List,
    Remove,
    Pause,
    Resume,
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
    ScheduledReminder {
        duration_ms: i64,
        target_at_ms: i64,
        label: String,
    },
    Pomodoro {
        #[serde(skip_serializing_if = "Option::is_none")]
        focus_min: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        break_min: Option<u32>,
        label: String,
    },
    Task {
        title: String,
        list_slug: Option<String>,
        priority: u8,
        due_at_ms: Option<i64>,
        due_has_time: bool,
    },
    Recurrence {
        rule: RecurrenceRule,
        next_fire_at_ms: i64,
        label: String,
    },
    ManageReminders {
        action: ManageAction,
        query: Option<String>,
    },
    CalendarSync {
        path: Option<String>,
    },
    Focus {
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
    },
    BlockSites {
        domains: Vec<String>,
    },
    UnblockSites {
        domains: Vec<String>,
    },
    Countdown {
        target_at_ms: i64,
        has_time: bool,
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
    if let Some(after_at) = tokens[0].strip_prefix('@') {
        return parse_at_shorthand(after_at, &tokens[1..], now_ms, tz);
    }
    match first_lower.as_str() {
        "/t" | "/task" => parse_slash_task(trimmed, now_ms, tz),
        "/cd" | "/countdown" | "/until" => parse_slash_countdown(&tokens[1..], now_ms, tz),
        "/every" => parse_slash_every(&tokens[1..], now_ms, tz),
        "/pomo" => parse_pomodoro(&tokens[1..]),
        "/focus" => parse_slash_focus(&tokens[1..]),
        "/block" => parse_slash_block(&tokens[1..], true),
        "/unblock" => parse_slash_block(&tokens[1..], false),
        "/list" => parse_slash_manage(ManageAction::List, &tokens[1..]),
        "/rm" | "/remove" | "/del" => parse_slash_manage(ManageAction::Remove, &tokens[1..]),
        "/pause" => parse_slash_manage(ManageAction::Pause, &tokens[1..]),
        "/resume" => parse_slash_manage(ManageAction::Resume, &tokens[1..]),
        "/import" => {
            let p = tokens[1..].join(" ").trim().to_string();
            let path = if p.is_empty() { None } else { Some(p) };
            let preview = match &path {
                Some(s) => format!("Import calendar from {s}"),
                None => "Sync configured calendars".to_string(),
            };
            Ok(ParseResult {
                intent: ParsedIntent::CalendarSync { path },
                preview,
            })
        }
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
                    "unrecognized command '{}'; try 10m, @15:30, @fri 14:00, /cd, /t, /every, /pomo, /focus, /block, /unblock, /rm, /pause, or /resume",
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

fn parse_at_shorthand(
    first_part: &str,
    rest: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if first_part.is_empty() {
        return Err("missing time or date after '@' (e.g. @15:30, @3pm, @fri 14:00)".to_string());
    }

    let now_dt = tz.from_epoch_ms(now_ms);

    // Date-scheduled form: `@fri 14:00 dentist`, `@tmr 9am standup`, `@12-25 09:00`
    if let Ok((y, m, d)) = parse_date_token(first_part, now_dt) {
        if rest.is_empty() {
            return Err(format!(
                "missing clock time after '@{first_part}' (e.g. @{first_part} 14:00)"
            ));
        }
        let ((hour, minute), consumed) = consume_clock_time(rest)?;
        let label = clean_label(&rest[consumed..]);
        let target_dt = LocalDateTime {
            year: y,
            month: m,
            day: d,
            hour,
            minute,
            second: 0,
        };
        let target_at_ms = tz.to_epoch_ms(target_dt)?;
        if target_at_ms <= now_ms {
            return Err(format!(
                "scheduled time {y:04}-{m:02}-{d:02} {hour:02}:{minute:02} is in the past"
            ));
        }
        let duration_ms = target_at_ms - now_ms;
        let preview = if label.is_empty() {
            format!("Scheduled {y:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
        } else {
            format!("Scheduled {y:04}-{m:02}-{d:02} {hour:02}:{minute:02} — {label}")
        };
        return Ok(ParseResult {
            intent: ParsedIntent::ScheduledReminder {
                duration_ms,
                target_at_ms,
                label,
            },
            preview,
        });
    }

    // Time-only form: `@15:30 tea`, `@3pm call`, `@3:30 pm tea`
    let mut time_tokens: Vec<&str> = Vec::with_capacity(rest.len() + 1);
    time_tokens.push(first_part);
    time_tokens.extend_from_slice(rest);

    let ((hour, minute), consumed) = consume_clock_time(&time_tokens)?;
    let label = clean_label(&time_tokens[consumed..]);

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

fn parse_weekday_name(s: &str) -> Option<u8> {
    match s.to_ascii_lowercase().as_str() {
        "mon" | "monday" => Some(0),
        "tue" | "tues" | "tuesday" => Some(1),
        "wed" | "wednesday" => Some(2),
        "thu" | "thur" | "thurs" | "thursday" => Some(3),
        "fri" | "friday" => Some(4),
        "sat" | "saturday" => Some(5),
        "sun" | "sunday" => Some(6),
        _ => None,
    }
}

/// Parse a date token relative to `now_dt`:
/// `today`/`tonight`, `tomorrow`/`tmr`/`tom`, `nw`/`nextweek`, `+Nd`, weekday (`mon`..`sun`), `MM-DD`, or `YYYY-MM-DD`.
fn parse_date_token(token: &str, now_dt: LocalDateTime) -> Result<(i32, u32, u32), String> {
    let lower = token.to_ascii_lowercase();
    if lower == "today" {
        return Ok((now_dt.year, now_dt.month, now_dt.day));
    }
    if lower == "tonight" {
        return Ok((now_dt.year, now_dt.month, now_dt.day));
    }
    if matches!(lower.as_str(), "tomorrow" | "tmr" | "tmrw" | "tom") {
        return Ok(add_days_civil(now_dt.year, now_dt.month, now_dt.day, 1));
    }
    if matches!(lower.as_str(), "nw" | "nextweek") {
        // Next Monday (strictly in the future).
        let today_wd = weekday_of(now_dt.year, now_dt.month, now_dt.day) as i64;
        let delta = (7 - today_wd).rem_euclid(7);
        let delta = if delta == 0 { 7 } else { delta };
        return Ok(add_days_civil(now_dt.year, now_dt.month, now_dt.day, delta));
    }
    if let Some(n) = lower.strip_prefix('+').and_then(|r| r.strip_suffix('d')) {
        if let Ok(n) = n.parse::<i64>() {
            if (1..=3650).contains(&n) {
                return Ok(add_days_civil(now_dt.year, now_dt.month, now_dt.day, n));
            }
        }
    }
    if let Some(target_wd) = parse_weekday_name(&lower) {
        let today_wd = weekday_of(now_dt.year, now_dt.month, now_dt.day);
        let mut delta = ((target_wd as i64) - (today_wd as i64)).rem_euclid(7);
        if delta == 0 {
            delta = 7;
        }
        return Ok(add_days_civil(now_dt.year, now_dt.month, now_dt.day, delta));
    }

    let parts: Vec<&str> = token.split('-').collect();
    if parts.len() == 2 {
        let m: u32 = parts[0]
            .parse()
            .map_err(|_| format!("invalid month in date '{token}'"))?;
        let d: u32 = parts[1]
            .parse()
            .map_err(|_| format!("invalid day in date '{token}'"))?;
        if !(1..=12).contains(&m) || d == 0 || d > days_in_month(now_dt.year, m) {
            return Err(format!("invalid date '{token}' (expected MM-DD)"));
        }
        let mut y = now_dt.year;
        let cand_days = days_from_civil(y as i64, m as i64, d as i64);
        let today_days = days_from_civil(now_dt.year as i64, now_dt.month as i64, now_dt.day as i64);
        if cand_days < today_days {
            y += 1;
        }
        return Ok((y, m, d));
    }
    if parts.len() == 3 {
        let y: i32 = parts[0]
            .parse()
            .map_err(|_| format!("invalid year in date '{token}'"))?;
        let m: u32 = parts[1]
            .parse()
            .map_err(|_| format!("invalid month in date '{token}'"))?;
        let d: u32 = parts[2]
            .parse()
            .map_err(|_| format!("invalid day in date '{token}'"))?;
        if !(1970..=2999).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
            return Err(format!("invalid date '{token}' (expected YYYY-MM-DD)"));
        }
        return Ok((y, m, d));
    }

    Err(format!(
        "invalid date '{token}' (expected today, tomorrow, mon..sun, MM-DD, or YYYY-MM-DD)"
    ))
}

fn parse_weekdays_spec(spec: &str) -> Result<Vec<u8>, String> {
    let lower = spec.to_ascii_lowercase();
    if lower == "weekdays" {
        return Ok(vec![0, 1, 2, 3, 4]);
    }
    if lower == "weekends" {
        return Ok(vec![5, 6]);
    }
    let mut days = Vec::new();
    for part in lower.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let wd = parse_weekday_name(p).ok_or_else(|| {
            format!("invalid weekday '{p}' (expected mon..sun, weekdays, or weekends)")
        })?;
        if !days.contains(&wd) {
            days.push(wd);
        }
    }
    if days.is_empty() {
        return Err("missing weekdays (e.g. mon,wed,fri)".to_string());
    }
    days.sort_unstable();
    Ok(days)
}

fn parse_month_day(token: &str) -> Result<u32, String> {
    let lower = token.to_ascii_lowercase();
    let stripped = lower
        .strip_suffix("st")
        .or_else(|| lower.strip_suffix("nd"))
        .or_else(|| lower.strip_suffix("rd"))
        .or_else(|| lower.strip_suffix("th"))
        .unwrap_or(&lower);
    let day: u32 = stripped
        .parse()
        .map_err(|_| format!("invalid day of month '{token}' (expected 1..31)"))?;
    if !(1..=31).contains(&day) {
        return Err(format!("day of month {day} out of range (expected 1..31)"));
    }
    Ok(day)
}

fn is_ordinal_day_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    let stripped = lower
        .strip_suffix("st")
        .or_else(|| lower.strip_suffix("nd"))
        .or_else(|| lower.strip_suffix("rd"))
        .or_else(|| lower.strip_suffix("th"));
    match stripped {
        Some(num) => !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// Unified recurrence command:
/// - `/every day <time> [label]`
/// - `/every <mon,wed|weekdays|weekends> <time> [label]`
/// - `/every <1st..31st> <time> [label]` or `/every month <day> <time> [label]`
/// - `/every <duration> [label]`
fn parse_slash_every(
    tokens: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err(
            "usage: /every <day|mon,wed|1st|45m> [time] [label] (e.g. /every day 21:00 bedtime)"
                .to_string(),
        );
    }

    let first_lower = tokens[0].to_ascii_lowercase();

    // 1) Daily: `/every day 21:00 bedtime`
    if first_lower == "day" || first_lower == "daily" {
        if tokens.len() < 2 {
            return Err("usage: /every day <time> [label] (e.g. /every day 21:00 bedtime)".to_string());
        }
        let ((hour, minute), consumed) = consume_clock_time(&tokens[1..])?;
        let label = clean_label(&tokens[1 + consumed..]);
        let rule = RecurrenceRule::Daily { hour, minute };
        let next_fire_at_ms = rule.next_occurrence_ms(now_ms, tz)?;
        let desc = rule.describe();
        let preview = if label.is_empty() {
            desc
        } else {
            format!("{desc} — {label}")
        };
        return Ok(ParseResult {
            intent: ParsedIntent::Recurrence {
                rule,
                next_fire_at_ms,
                label,
            },
            preview,
        });
    }

    // 2) Monthly explicit: `/every month 1 09:00 rent`
    if first_lower == "month" || first_lower == "monthly" {
        if tokens.len() < 3 {
            return Err("usage: /every month <day> <time> [label] (e.g. /every month 1 09:00 rent)".to_string());
        }
        let day = parse_month_day(tokens[1])?;
        let ((hour, minute), consumed) = consume_clock_time(&tokens[2..])?;
        let label = clean_label(&tokens[2 + consumed..]);
        let rule = RecurrenceRule::Monthly { day, hour, minute };
        let next_fire_at_ms = rule.next_occurrence_ms(now_ms, tz)?;
        let desc = rule.describe();
        let preview = if label.is_empty() {
            desc
        } else {
            format!("{desc} — {label}")
        };
        return Ok(ParseResult {
            intent: ParsedIntent::Recurrence {
                rule,
                next_fire_at_ms,
                label,
            },
            preview,
        });
    }

    // 3) Weekly: `/every mon,wed 18:00 gym` or `/every weekdays 08:30 standup`
    if let Ok(weekdays) = parse_weekdays_spec(tokens[0]) {
        if tokens.len() < 2 {
            return Err(format!(
                "usage: /every {} <time> [label] (e.g. /every mon,wed 18:00 gym)",
                tokens[0]
            ));
        }
        let ((hour, minute), consumed) = consume_clock_time(&tokens[1..])?;
        let label = clean_label(&tokens[1 + consumed..]);
        let rule = RecurrenceRule::Weekly {
            weekdays,
            hour,
            minute,
        };
        let next_fire_at_ms = rule.next_occurrence_ms(now_ms, tz)?;
        let desc = rule.describe();
        let preview = if label.is_empty() {
            desc
        } else {
            format!("{desc} — {label}")
        };
        return Ok(ParseResult {
            intent: ParsedIntent::Recurrence {
                rule,
                next_fire_at_ms,
                label,
            },
            preview,
        });
    }

    // 4) Monthly ordinal: `/every 1st 09:00 rent`
    if is_ordinal_day_token(tokens[0]) {
        if tokens.len() < 2 {
            return Err(format!(
                "usage: /every {} <time> [label] (e.g. /every 1st 09:00 rent)",
                tokens[0]
            ));
        }
        let day = parse_month_day(tokens[0])?;
        let ((hour, minute), consumed) = consume_clock_time(&tokens[1..])?;
        let label = clean_label(&tokens[1 + consumed..]);
        let rule = RecurrenceRule::Monthly { day, hour, minute };
        let next_fire_at_ms = rule.next_occurrence_ms(now_ms, tz)?;
        let desc = rule.describe();
        let preview = if label.is_empty() {
            desc
        } else {
            format!("{desc} — {label}")
        };
        return Ok(ParseResult {
            intent: ParsedIntent::Recurrence {
                rule,
                next_fire_at_ms,
                label,
            },
            preview,
        });
    }

    // 5) Interval: `/every 45m stretch`
    let (interval_ms, consumed) = consume_duration(tokens)?;
    let label = clean_label(&tokens[consumed..]);
    let rule = RecurrenceRule::Interval { interval_ms };
    let next_fire_at_ms = rule.next_occurrence_ms(now_ms, tz)?;
    let desc = rule.describe();
    let preview = if label.is_empty() {
        desc
    } else {
        format!("{desc} — {label}")
    };

    Ok(ParseResult {
        intent: ParsedIntent::Recurrence {
            rule,
            next_fire_at_ms,
            label,
        },
        preview,
    })
}

fn parse_month_name(s: &str) -> Option<u32> {
    match s.trim_end_matches(',').to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

pub(crate) fn month_short(m: u32) -> &'static str {
    match m {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "?",
    }
}

fn parse_day_number(token: &str) -> Option<u32> {
    let trimmed = token.trim_end_matches(',');
    parse_month_day(trimmed).ok()
}

fn parse_year_number(token: &str) -> Option<i32> {
    let trimmed = token.trim_end_matches(',');
    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let y: i32 = trimmed.parse().ok()?;
        if (1970..=2999).contains(&y) {
            return Some(y);
        }
    }
    None
}

fn resolve_month_day_year(
    month: u32,
    day: u32,
    explicit_year: Option<i32>,
    now_dt: LocalDateTime,
) -> Result<(i32, u32, u32), String> {
    let today_days = days_from_civil(now_dt.year as i64, now_dt.month as i64, now_dt.day as i64);
    let year = match explicit_year {
        Some(y) => y,
        None => {
            let max_this_year = days_in_month(now_dt.year, month);
            if day <= max_this_year {
                let cand = days_from_civil(now_dt.year as i64, month as i64, day as i64);
                if cand < today_days {
                    now_dt.year + 1
                } else {
                    now_dt.year
                }
            } else {
                now_dt.year + 1
            }
        }
    };
    if day == 0 || day > days_in_month(year, month) {
        return Err(format!("invalid date: {} {day}, {year}", month_short(month)));
    }
    Ok((year, month, day))
}

fn parse_relative_days_token(token: &str) -> Option<i64> {
    let lower = token.to_ascii_lowercase();
    if let Some(n) = lower.strip_suffix('d') {
        if let Ok(v) = n.parse::<i64>() {
            if (1..=3650).contains(&v) {
                return Some(v);
            }
        }
    }
    if let Some(n) = lower.strip_suffix('w') {
        if let Ok(v) = n.parse::<i64>() {
            if (1..=520).contains(&v) {
                return Some(v * 7);
            }
        }
    }
    None
}

/// Silent countdown command:
/// `/cd <date> [time] <label>` (aliases: `/countdown`, `/until`)
/// Examples:
/// - `/cd 2027-01-13 Strat Python Exam`
/// - `/cd jan 13 Strat Python Exam`
/// - `/cd jan 13 14:00 Exam`
/// - `/cd tomorrow Dentist`
/// - `/cd in 5d Launch`
fn parse_slash_countdown(
    tokens: &[&str],
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Err(
            "usage: /cd <date> [time] <label> (e.g. /cd jan 13 Strat Python Exam, /cd 2027-01-13 14:00 Exam)"
                .to_string(),
        );
    }

    let now_dt = tz.from_epoch_ms(now_ms);
    let today_days = days_from_civil(now_dt.year as i64, now_dt.month as i64, now_dt.day as i64);

    let first_lower = tokens[0].to_ascii_lowercase();
    let (target_at_ms, has_time, consumed_date_time): (i64, bool, usize) =
        if first_lower == "in" && tokens.len() >= 2 {
            // Check pure day/week first (`in 5d`, `in 2w`) so it targets local midnight unless a time follows
            if let Some(delta_days) = parse_relative_days_token(tokens[1]) {
                let (y, m, d) = add_days_civil(now_dt.year, now_dt.month, now_dt.day, delta_days);
                let mut idx = 2;
                let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
                let ms = tz.to_epoch_ms(LocalDateTime {
                    year: y,
                    month: m,
                    day: d,
                    hour,
                    minute,
                    second: 0,
                })?;
                (ms, has_t, idx)
            } else {
                let (dur_ms, used) = consume_duration(&tokens[1..])?;
                let ms = now_ms
                    .checked_add(dur_ms)
                    .ok_or_else(|| "countdown duration overflow".to_string())?;
                (ms, true, 1 + used)
            }
        } else if first_lower == "next" && tokens.len() >= 2 {
            if let Some(target_wd) = parse_weekday_name(tokens[1]) {
                let today_wd = weekday_of(now_dt.year, now_dt.month, now_dt.day);
                let mut delta = ((target_wd as i64) - (today_wd as i64)).rem_euclid(7);
                if delta == 0 {
                    delta = 7;
                }
                let (y, m, d) = add_days_civil(now_dt.year, now_dt.month, now_dt.day, delta);
                let mut idx = 2;
                let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
                let ms = tz.to_epoch_ms(LocalDateTime {
                    year: y,
                    month: m,
                    day: d,
                    hour,
                    minute,
                    second: 0,
                })?;
                (ms, has_t, idx)
            } else {
                return Err(format!(
                    "expected weekday after 'next' (e.g. /cd next mon Launch), got '{}'",
                    tokens[1]
                ));
            }
        } else if let Some(month) = parse_month_name(tokens[0]) {
            if tokens.len() < 2 {
                return Err(format!("missing day after '{}' (e.g. /cd {} 13 Exam)", tokens[0], tokens[0]));
            }
            let day = parse_day_number(tokens[1])
                .ok_or_else(|| format!("invalid day '{}' after '{}'", tokens[1], tokens[0]))?;
            let mut idx = 2;
            let explicit_year = if idx < tokens.len() {
                if let Some(y) = parse_year_number(tokens[idx]) {
                    idx += 1;
                    Some(y)
                } else {
                    None
                }
            } else {
                None
            };
            let (y, m, d) = resolve_month_day_year(month, day, explicit_year, now_dt)?;
            let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
            let ms = tz.to_epoch_ms(LocalDateTime {
                year: y,
                month: m,
                day: d,
                hour,
                minute,
                second: 0,
            })?;
            (ms, has_t, idx)
        } else if tokens.len() >= 2
            && parse_day_number(tokens[0]).is_some()
            && parse_month_name(tokens[1]).is_some()
        {
            let day = parse_day_number(tokens[0]).unwrap();
            let month = parse_month_name(tokens[1]).unwrap();
            let mut idx = 2;
            let explicit_year = if idx < tokens.len() {
                if let Some(y) = parse_year_number(tokens[idx]) {
                    idx += 1;
                    Some(y)
                } else {
                    None
                }
            } else {
                None
            };
            let (y, m, d) = resolve_month_day_year(month, day, explicit_year, now_dt)?;
            let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
            let ms = tz.to_epoch_ms(LocalDateTime {
                year: y,
                month: m,
                day: d,
                hour,
                minute,
                second: 0,
            })?;
            (ms, has_t, idx)
        } else if let Ok((y, m, d)) = parse_date_token(tokens[0], now_dt) {
            let mut idx = 1;
            let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
            let ms = tz.to_epoch_ms(LocalDateTime {
                year: y,
                month: m,
                day: d,
                hour,
                minute,
                second: 0,
            })?;
            (ms, has_t, idx)
        } else if let Some(delta_days) = parse_relative_days_token(tokens[0]) {
            let (y, m, d) = add_days_civil(now_dt.year, now_dt.month, now_dt.day, delta_days);
            let mut idx = 1;
            let (hour, minute, has_t) = consume_optional_countdown_time(tokens, &mut idx);
            let ms = tz.to_epoch_ms(LocalDateTime {
                year: y,
                month: m,
                day: d,
                hour,
                minute,
                second: 0,
            })?;
            (ms, has_t, idx)
        } else {
            return Err(format!(
                "invalid date '{}' (try YYYY-MM-DD, jan 13, tomorrow, fri, or in 5d)",
                tokens[0]
            ));
        };

    let target_dt = tz.from_epoch_ms(target_at_ms);
    let target_days =
        days_from_civil(target_dt.year as i64, target_dt.month as i64, target_dt.day as i64);
    if target_days < today_days {
        return Err(format!(
            "countdown date {:04}-{:02}-{:02} is in the past",
            target_dt.year, target_dt.month, target_dt.day
        ));
    }

    let label = clean_label(&tokens[consumed_date_time..]);
    if label.is_empty() {
        return Err("missing label for countdown (e.g. /cd jan 13 Strat Python Exam)".to_string());
    }

    let date_part = if target_dt.year != now_dt.year {
        format!(
            "{} {}, {}",
            month_short(target_dt.month),
            target_dt.day,
            target_dt.year
        )
    } else {
        format!("{} {}", month_short(target_dt.month), target_dt.day)
    };
    let when_str = if has_time {
        format!("{date_part} {:02}:{:02}", target_dt.hour, target_dt.minute)
    } else {
        date_part
    };

    Ok(ParseResult {
        intent: ParsedIntent::Countdown {
            target_at_ms,
            has_time,
            label: label.clone(),
        },
        preview: format!("Countdown {when_str} — {label}"),
    })
}

fn consume_optional_countdown_time(tokens: &[&str], idx: &mut usize) -> (u32, u32, bool) {
    if *idx >= tokens.len() {
        return (0, 0, false);
    }
    let start = if tokens[*idx].eq_ignore_ascii_case("at") && *idx + 1 < tokens.len() {
        *idx + 1
    } else {
        *idx
    };
    if let Ok(((h, m), used)) = consume_clock_time(&tokens[start..]) {
        *idx = start + used;
        (h, m, true)
    } else {
        (0, 0, false)
    }
}

fn parse_slash_focus(tokens: &[&str]) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Ok(ParseResult {
            intent: ParsedIntent::Focus { enabled: None },
            preview: "Toggle Focus Mode".to_string(),
        });
    }
    match tokens[0].to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "start" => Ok(ParseResult {
            intent: ParsedIntent::Focus {
                enabled: Some(true),
            },
            preview: "Focus Mode ON".to_string(),
        }),
        "off" | "0" | "false" | "stop" => Ok(ParseResult {
            intent: ParsedIntent::Focus {
                enabled: Some(false),
            },
            preview: "Focus Mode OFF".to_string(),
        }),
        other => Err(format!(
            "usage: /focus [on|off] (unexpected argument '{other}')"
        )),
    }
}

fn parse_slash_block(tokens: &[&str], block: bool) -> Result<ParseResult, String> {
    let cmd = if block { "/block" } else { "/unblock" };
    if tokens.is_empty() {
        return Err(format!("usage: {cmd} <domain...> (e.g. {cmd} youtube.com)"));
    }
    let mut domains = Vec::with_capacity(tokens.len());
    for tok in tokens {
        for part in tok.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = crate::blocker::normalize_domain(trimmed)?;
            if !domains.contains(&norm) {
                domains.push(norm);
            }
        }
    }
    if domains.is_empty() {
        return Err(format!("usage: {cmd} <domain...>"));
    }
    let joined = domains.join(", ");
    if block {
        Ok(ParseResult {
            intent: ParsedIntent::BlockSites { domains },
            preview: format!("Block: {joined}"),
        })
    } else {
        Ok(ParseResult {
            intent: ParsedIntent::UnblockSites { domains },
            preview: format!("Unblock: {joined}"),
        })
    }
}

fn parse_slash_manage(action: ManageAction, rest: &[&str]) -> Result<ParseResult, String> {
    let query_str = rest.join(" ").trim().to_string();
    let query = if query_str.is_empty() {
        None
    } else {
        Some(query_str)
    };
    if !matches!(action, ManageAction::List) && query.is_none() {
        let cmd = match action {
            ManageAction::Remove => "/rm <name or id>",
            ManageAction::Pause => "/pause <name or id>",
            ManageAction::Resume => "/resume <name or id>",
            ManageAction::List => "/list",
        };
        return Err(format!("usage: {cmd}"));
    }
    let preview = match (action, &query) {
        (ManageAction::List, None) => "List reminders & recurrences".to_string(),
        (ManageAction::List, Some(q)) => format!("List reminders matching '{q}'"),
        (ManageAction::Remove, Some(q)) => format!("Remove '{q}'"),
        (ManageAction::Pause, Some(q)) => format!("Pause '{q}'"),
        (ManageAction::Resume, Some(q)) => format!("Resume '{q}'"),
        _ => unreachable!(),
    };
    Ok(ParseResult {
        intent: ParsedIntent::ManageReminders { action, query },
        preview,
    })
}

fn parse_slash_task(
    full_input: &str,
    now_ms: i64,
    tz: &impl TimeZone,
) -> Result<ParseResult, String> {
    // Strip leading `/t`
    let after = full_input
        .split_once(char::is_whitespace)
        .map_or("", |(_, r)| r)
        .trim();
    if after.is_empty() {
        return Err("usage: /t <title> [!1-3] [#list] [due <date> | @<time> | @<date> [time]]".to_string());
    }

    // Tokenize while preserving a quoted title segment if present
    let mut tokens: Vec<String> = Vec::new();
    let mut chars = after.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut quoted = String::new();
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    break;
                }
                quoted.push(ch);
            }
            if !quoted.is_empty() {
                tokens.push(quoted);
            }
        } else {
            let mut tok = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                tok.push(ch);
                chars.next();
            }
            tokens.push(tok);
        }
    }

    let now_dt = tz.from_epoch_ms(now_ms);
    let mut title_parts: Vec<String> = Vec::new();
    let mut list_slug: Option<String> = None;
    let mut priority: u8 = 0;
    let mut due_at_ms: Option<i64> = None;
    let mut due_has_time = false;
    let mut due_label: Option<String> = None;

    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok == "!1" || tok == "!2" || tok == "!3" {
            priority = tok[1..].parse().unwrap_or(0);
            i += 1;
            continue;
        }
        if let Some(list) = tok.strip_prefix('#') {
            if !list.is_empty() {
                list_slug = Some(list.to_ascii_lowercase());
                i += 1;
                continue;
            }
        }
        if let Some(time_part) = tok.strip_prefix('@') {
            // `@<date> [time]` (e.g. `@tom 12:30`, `@fri`) or `@<time>`.
            if let Ok((y, m, d)) = parse_date_token(time_part, now_dt) {
                let rest: Vec<&str> = tokens[i + 1..].iter().map(String::as_str).collect();
                let (hour, minute, has_time, used) = match consume_clock_time(&rest) {
                    Ok(((h, mi), n)) => (h, mi, true, n),
                    Err(_) => (23, 59, false, 0),
                };
                let target = LocalDateTime { year: y, month: m, day: d, hour, minute, second: 0 };
                let ms = tz.to_epoch_ms(target)?;
                if has_time && ms <= now_ms {
                    return Err(format!(
                        "due time {y:04}-{m:02}-{d:02} {hour:02}:{minute:02} is in the past"
                    ));
                }
                due_at_ms = Some(ms);
                due_has_time = has_time;
                due_label = Some(if has_time {
                    format!("{y:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
                } else {
                    format!("{y:04}-{m:02}-{d:02}")
                });
                i += 1 + used;
                continue;
            }
            let slice = [time_part];
            let ((hour, minute), _) = consume_clock_time(&slice)?;
            let cand = LocalDateTime {
                year: now_dt.year,
                month: now_dt.month,
                day: now_dt.day,
                hour,
                minute,
                second: 0,
            };
            let today_ms = tz.to_epoch_ms(cand)?;
            let (ms, rolled) = if today_ms <= now_ms {
                let (_, tmr_ms) = tz.next_day_at(now_dt, hour, minute, 0)?;
                (tmr_ms, true)
            } else {
                (today_ms, false)
            };
            due_at_ms = Some(ms);
            due_has_time = true;
            due_label = Some(if rolled {
                format!("tomorrow {hour:02}:{minute:02}")
            } else {
                format!("{hour:02}:{minute:02}")
            });
            i += 1;
            continue;
        }
        if tok.eq_ignore_ascii_case("due") && i + 1 < tokens.len() {
            let date_tok = &tokens[i + 1];
            let (y, m, d) = parse_date_token(date_tok, now_dt)?;
            i += 2;
            // Optional time right after date
            let mut hour = 23_u32;
            let mut minute = 59_u32;
            let mut has_time = false;
            if i < tokens.len() {
                let next_tok = &tokens[i];
                let candidate = next_tok.strip_prefix('@').unwrap_or(next_tok.as_str());
                let slice = [candidate];
                if let Ok(((h, min), _)) = consume_clock_time(&slice) {
                    hour = h;
                    minute = min;
                    has_time = true;
                    i += 1;
                }
            }
            let target = LocalDateTime {
                year: y,
                month: m,
                day: d,
                hour,
                minute,
                second: 0,
            };
            due_at_ms = Some(tz.to_epoch_ms(target)?);
            due_has_time = has_time;
            due_label = Some(if has_time {
                format!("{y:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
            } else {
                format!("{y:04}-{m:02}-{d:02}")
            });
            continue;
        }
        title_parts.push(tok.clone());
        i += 1;
    }

    let title = title_parts.join(" ").trim().to_string();
    if title.is_empty() {
        return Err("missing task title after '/t'".to_string());
    }

    let mut meta: Vec<String> = Vec::new();
    if priority > 0 {
        meta.push(format!("!{priority}"));
    }
    if let Some(ref slug) = list_slug {
        meta.push(format!("#{slug}"));
    }
    if let Some(ref dl) = due_label {
        meta.push(format!("due {dl}"));
    }
    let preview = if meta.is_empty() {
        format!("Task: {title}")
    } else {
        format!("Task: {title} [{}]", meta.join(" · "))
    };

    Ok(ParseResult {
        intent: ParsedIntent::Task {
            title,
            list_slug,
            priority,
            due_at_ms,
            due_has_time,
        },
        preview,
    })
}

fn parse_pomodoro(tokens: &[&str]) -> Result<ParseResult, String> {
    if tokens.is_empty() {
        return Ok(ParseResult {
            intent: ParsedIntent::Pomodoro {
                focus_min: None,
                break_min: None,
                label: String::new(),
            },
            preview: "Start Pomodoro".to_string(),
        });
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
            focus_min: Some(focus_min),
            break_min: Some(break_min),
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

        let p0 = parse_input_with_tz("/pomo", now, &tz).unwrap();
        assert_eq!(
            p0.intent,
            ParsedIntent::Pomodoro {
                focus_min: None,
                break_min: None,
                label: String::new(),
            }
        );
        assert_eq!(p0.preview, "Start Pomodoro");

        let p1 = parse_input_with_tz("/pomo 50/10", now, &tz).unwrap();
        assert_eq!(
            p1.intent,
            ParsedIntent::Pomodoro {
                focus_min: Some(50),
                break_min: Some(10),
                label: String::new(),
            }
        );
        assert_eq!(p1.preview, "Pomodoro 50/10");

        let p2 = parse_input_with_tz("pomo 25/5 write docs", now, &tz).unwrap();
        assert_eq!(
            p2.intent,
            ParsedIntent::Pomodoro {
                focus_min: Some(25),
                break_min: Some(5),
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
            "pomo 25",
            "pomo 0/5",
            "pomo 25/0",
            "pomo abc/def",
            "/daily 21:00 bed",
            "/weekly mon 18:00 gym",
            "/monthly 1 09:00 rent",
            "/on fri 14:00 dentist",
            "/block",
            "/block localhost",
            "/focus maybe",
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

    #[test]
    fn parse_at_shorthand_24h_12h_and_dates() {
        let tz = FixedOffsetTz { offset_secs: 0 };
        // 2026-12-16 (Wednesday) 10:00:00 UTC
        let now = tz
            .to_epoch_ms(LocalDateTime {
                year: 2026,
                month: 12,
                day: 16,
                hour: 10,
                minute: 0,
                second: 0,
            })
            .unwrap();

        // Same day 24h
        let r1 = parse_input_with_tz("@11:30 standup", now, &tz).unwrap();
        match r1.intent {
            ParsedIntent::Reminder {
                duration_ms,
                label,
                ..
            } => {
                assert_eq!(duration_ms, 90 * 60 * 1000);
                assert_eq!(label, "standup");
            }
            other => panic!("expected reminder, got {other:?}"),
        }
        assert!(r1.preview.contains("at 11:30"));

        // Same day 12h
        let r12 = parse_input_with_tz("@3pm call", now, &tz).unwrap();
        assert!(r12.preview.contains("at 15:00 — call"));
        let r12b = parse_input_with_tz("@3:30 pm tea", now, &tz).unwrap();
        assert!(r12b.preview.contains("at 15:30 — tea"));

        // Past time rolls to tomorrow
        let r2 = parse_input_with_tz("@09:05", now, &tz).unwrap();
        assert!(r2.preview.contains("tomorrow at 09:05"));

        // Scheduled date form: @fri 14:00 dentist
        let on = parse_input_with_tz("@fri 14:00 dentist", now, &tz).unwrap();
        match on.intent {
            ParsedIntent::ScheduledReminder {
                target_at_ms,
                label,
                ..
            } => {
                let dt = tz.from_epoch_ms(target_at_ms);
                assert_eq!((dt.year, dt.month, dt.day, dt.hour, dt.minute), (2026, 12, 18, 14, 0));
                assert_eq!(label, "dentist");
            }
            other => panic!("expected scheduled reminder, got {other:?}"),
        }

        // Scheduled tomorrow 12h
        let tmr = parse_input_with_tz("@tmr 9am standup", now, &tz).unwrap();
        match tmr.intent {
            ParsedIntent::ScheduledReminder {
                target_at_ms,
                label,
                ..
            } => {
                let dt = tz.from_epoch_ms(target_at_ms);
                assert_eq!((dt.year, dt.month, dt.day, dt.hour, dt.minute), (2026, 12, 17, 9, 0));
                assert_eq!(label, "standup");
            }
            other => panic!("expected scheduled reminder, got {other:?}"),
        }

        // Rejects invalid 24h
        assert!(parse_input_with_tz("@24:00", now, &tz).is_err());
    }

    #[test]
    fn parse_slash_t_variants() {
        let tz = FixedOffsetTz { offset_secs: 0 };
        let now = tz
            .to_epoch_ms(LocalDateTime {
                year: 2026,
                month: 12,
                day: 16, // Wednesday
                hour: 10,
                minute: 0,
                second: 0,
            })
            .unwrap();

        let r = parse_input_with_tz("/t buy milk !2 #groceries due fri 14:00", now, &tz).unwrap();
        match r.intent {
            ParsedIntent::Task {
                title,
                list_slug,
                priority,
                due_at_ms,
                due_has_time,
            } => {
                assert_eq!(title, "buy milk");
                assert_eq!(list_slug.as_deref(), Some("groceries"));
                assert_eq!(priority, 2);
                assert!(due_has_time);
                let dt = tz.from_epoch_ms(due_at_ms.unwrap());
                assert_eq!((dt.year, dt.month, dt.day, dt.hour, dt.minute), (2026, 12, 18, 14, 0));
            }
            other => panic!("expected task, got {other:?}"),
        }

        let r2 = parse_input_with_tz("/t \"ship release\" !3 @5pm", now, &tz).unwrap();
        match r2.intent {
            ParsedIntent::Task {
                title,
                priority,
                due_has_time,
                due_at_ms,
                ..
            } => {
                assert_eq!(title, "ship release");
                assert_eq!(priority, 3);
                assert!(due_has_time);
                let dt = tz.from_epoch_ms(due_at_ms.unwrap());
                assert_eq!((dt.hour, dt.minute), (17, 0));
            }
            other => panic!("expected task, got {other:?}"),
        }
    }

    #[test]
    fn parse_unified_every_focus_and_block() {
        let tz = FixedOffsetTz { offset_secs: 0 };
        // 2026-12-16 (Wednesday) 10:00 UTC
        let now = tz
            .to_epoch_ms(LocalDateTime {
                year: 2026,
                month: 12,
                day: 16,
                hour: 10,
                minute: 0,
                second: 0,
            })
            .unwrap();

        // /every day
        let daily = parse_input_with_tz("/every day 21:00 bedtime", now, &tz).unwrap();
        match daily.intent {
            ParsedIntent::Recurrence { rule, next_fire_at_ms, label } => {
                assert_eq!(rule, RecurrenceRule::Daily { hour: 21, minute: 0 });
                let dt = tz.from_epoch_ms(next_fire_at_ms);
                assert_eq!((dt.day, dt.hour, dt.minute), (16, 21, 0));
                assert_eq!(label, "bedtime");
            }
            other => panic!("expected recurrence, got {other:?}"),
        }

        // /every weekdays / mon,wed
        let weekly = parse_input_with_tz("/every mon,wed 18:00 gym", now, &tz).unwrap();
        match weekly.intent {
            ParsedIntent::Recurrence { rule, next_fire_at_ms, label } => {
                assert_eq!(rule, RecurrenceRule::Weekly { weekdays: vec![0, 2], hour: 18, minute: 0 });
                let dt = tz.from_epoch_ms(next_fire_at_ms);
                assert_eq!((dt.day, dt.hour, dt.minute), (16, 18, 0));
                assert_eq!(label, "gym");
            }
            other => panic!("expected recurrence, got {other:?}"),
        }

        // /every 1st (and /every month 1)
        let monthly = parse_input_with_tz("/every 1st 09:00 rent", now, &tz).unwrap();
        match monthly.intent {
            ParsedIntent::Recurrence { rule, next_fire_at_ms, label } => {
                assert_eq!(rule, RecurrenceRule::Monthly { day: 1, hour: 9, minute: 0 });
                let dt = tz.from_epoch_ms(next_fire_at_ms);
                assert_eq!((dt.year, dt.month, dt.day, dt.hour), (2027, 1, 1, 9));
                assert_eq!(label, "rent");
            }
            other => panic!("expected recurrence, got {other:?}"),
        }

        let monthly2 = parse_input_with_tz("/every month 15 9am bills", now, &tz).unwrap();
        assert!(matches!(
            monthly2.intent,
            ParsedIntent::Recurrence {
                rule: RecurrenceRule::Monthly { day: 15, hour: 9, minute: 0 },
                ..
            }
        ));

        // /every duration
        let every = parse_input_with_tz("/every 45m stretch", now, &tz).unwrap();
        match every.intent {
            ParsedIntent::Recurrence { rule, next_fire_at_ms, label } => {
                assert_eq!(rule, RecurrenceRule::Interval { interval_ms: 45 * 60 * 1000 });
                assert_eq!(next_fire_at_ms, now + 45 * 60 * 1000);
                assert_eq!(label, "stretch");
            }
            other => panic!("expected recurrence, got {other:?}"),
        }

        // /focus
        assert_eq!(
            parse_input_with_tz("/focus", now, &tz).unwrap().intent,
            ParsedIntent::Focus { enabled: None }
        );
        assert_eq!(
            parse_input_with_tz("/focus on", now, &tz).unwrap().intent,
            ParsedIntent::Focus { enabled: Some(true) }
        );
        assert_eq!(
            parse_input_with_tz("/focus off", now, &tz).unwrap().intent,
            ParsedIntent::Focus { enabled: Some(false) }
        );

        // /block & /unblock
        let blk = parse_input_with_tz("/block https://www.youtube.com/watch?v=1 reddit.com", now, &tz).unwrap();
        assert_eq!(
            blk.intent,
            ParsedIntent::BlockSites {
                domains: vec!["youtube.com".to_string(), "reddit.com".to_string()]
            }
        );
        let unblk = parse_input_with_tz("/unblock reddit.com", now, &tz).unwrap();
        assert_eq!(
            unblk.intent,
            ParsedIntent::UnblockSites {
                domains: vec!["reddit.com".to_string()]
            }
        );

        // /list, /rm, /pause
        assert!(matches!(
            parse_input_with_tz("/list", now, &tz).unwrap().intent,
            ParsedIntent::ManageReminders { action: ManageAction::List, query: None }
        ));
        assert!(matches!(
            parse_input_with_tz("/rm bedtime", now, &tz).unwrap().intent,
            ParsedIntent::ManageReminders { action: ManageAction::Remove, query: Some(_) }
        ));
        assert!(matches!(
            parse_input_with_tz("/pause gym", now, &tz).unwrap().intent,
            ParsedIntent::ManageReminders { action: ManageAction::Pause, query: Some(_) }
        ));
        assert!(parse_input_with_tz("/rm", now, &tz).is_err());
    }

    #[test]
    fn tom_alias_and_dated_tasks() {
        let tz = FixedOffsetTz { offset_secs: 0 };
        let now = tz
            .to_epoch_ms(LocalDateTime { year: 2026, month: 12, day: 16, hour: 10, minute: 0, second: 0 })
            .unwrap(); // Wednesday

        let ymdhm = |ms: i64| {
            let d = tz.from_epoch_ms(ms);
            (d.year, d.month, d.day, d.hour, d.minute)
        };

        // `@tom` reminder
        match parse_input_with_tz("@tom 12:30 get groceries", now, &tz).unwrap().intent {
            ParsedIntent::ScheduledReminder { target_at_ms, label, .. } => {
                assert_eq!(ymdhm(target_at_ms), (2026, 12, 17, 12, 30));
                assert_eq!(label, "get groceries");
            }
            other => panic!("got {other:?}"),
        }
        // other aliases
        for (inp, want) in [("@tmrw 9am x", (2026, 12, 17, 9, 0)), ("@+3d 9am x", (2026, 12, 19, 9, 0)),
                            ("@nw 9am x", (2026, 12, 21, 9, 0)), ("@tonight 9pm x", (2026, 12, 16, 21, 0))] {
            match parse_input_with_tz(inp, now, &tz).unwrap().intent {
                ParsedIntent::ScheduledReminder { target_at_ms, .. } => assert_eq!(ymdhm(target_at_ms), want, "{inp}"),
                other => panic!("got {other:?}"),
            }
        }

        // `/t` with date + time
        match parse_input_with_tz("/t get groceries @tom 12:30 !1", now, &tz).unwrap().intent {
            ParsedIntent::Task { title, due_at_ms, due_has_time, priority, .. } => {
                assert_eq!(title, "get groceries");
                assert_eq!(priority, 1);
                assert!(due_has_time);
                assert_eq!(ymdhm(due_at_ms.unwrap()), (2026, 12, 17, 12, 30));
            }
            other => panic!("got {other:?}"),
        }
        // `/task` alias, date with am/pm and trailing title words
        match parse_input_with_tz("/task @fri 3pm dentist", now, &tz).unwrap().intent {
            ParsedIntent::Task { title, due_at_ms, .. } => {
                assert_eq!(title, "dentist");
                assert_eq!(ymdhm(due_at_ms.unwrap()), (2026, 12, 18, 15, 0));
            }
            other => panic!("got {other:?}"),
        }
        // date only => all-day due
        match parse_input_with_tz("/t pay rent @tom", now, &tz).unwrap().intent {
            ParsedIntent::Task { title, due_at_ms, due_has_time, .. } => {
                assert_eq!(title, "pay rent");
                assert!(!due_has_time);
                assert_eq!(tz.from_epoch_ms(due_at_ms.unwrap()).day, 17);
            }
            other => panic!("got {other:?}"),
        }
        // plain `@time` unchanged
        match parse_input_with_tz("/t call @5pm", now, &tz).unwrap().intent {
            ParsedIntent::Task { due_at_ms, .. } => assert_eq!(ymdhm(due_at_ms.unwrap()), (2026, 12, 16, 17, 0)),
            other => panic!("got {other:?}"),
        }
        // past time today rejected
        assert!(parse_input_with_tz("/t x @today 9am", now, &tz).is_err());
    }

    #[test]
    fn parses_slash_countdown_variants() {
        let tz = FixedOffsetTz { offset_secs: 8 * 3600 };
        // Thu 2026-12-24 21:55 local
        let now = tz
            .to_epoch_ms(LocalDateTime {
                year: 2026,
                month: 12,
                day: 24,
                hour: 21,
                minute: 55,
                second: 0,
            })
            .unwrap();
        let ymdhm = |ms: i64| {
            let d = tz.from_epoch_ms(ms);
            (d.year, d.month, d.day, d.hour, d.minute)
        };

        // Month + day rolls to next year
        match parse_input_with_tz("/cd jan 13 Strat Python Exam", now, &tz)
            .unwrap()
            .intent
        {
            ParsedIntent::Countdown {
                target_at_ms,
                has_time,
                label,
            } => {
                assert_eq!(label, "Strat Python Exam");
                assert!(!has_time);
                assert_eq!(ymdhm(target_at_ms), (2027, 1, 13, 0, 0));
            }
            other => panic!("got {other:?}"),
        }

        // ISO date + time
        match parse_input_with_tz("/countdown 2027-01-13 14:30 Exam", now, &tz)
            .unwrap()
            .intent
        {
            ParsedIntent::Countdown {
                target_at_ms,
                has_time,
                label,
            } => {
                assert_eq!(label, "Exam");
                assert!(has_time);
                assert_eq!(ymdhm(target_at_ms), (2027, 1, 13, 14, 30));
            }
            other => panic!("got {other:?}"),
        }

        // Relative days
        match parse_input_with_tz("/until in 5d Launch", now, &tz)
            .unwrap()
            .intent
        {
            ParsedIntent::Countdown {
                target_at_ms,
                has_time,
                label,
            } => {
                assert_eq!(label, "Launch");
                assert!(!has_time);
                assert_eq!(ymdhm(target_at_ms), (2026, 12, 29, 0, 0));
            }
            other => panic!("got {other:?}"),
        }

        // Past date rejected; missing label rejected
        assert!(parse_input_with_tz("/cd 2026-12-20 Past", now, &tz).is_err());
        assert!(parse_input_with_tz("/cd jan 13", now, &tz).is_err());
    }
}
