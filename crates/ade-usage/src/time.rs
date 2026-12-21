//! Zero-dependency UTC ISO-8601 parser, epoch normalizer, and Turkish relative time formatting.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix epoch timestamp in seconds.
pub fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Convert `SystemTime` to Unix epoch seconds.
pub fn system_time_to_epoch(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// Normalize a numeric timestamp (10-digit seconds or 13-digit milliseconds) to epoch seconds.
pub fn normalize_epoch_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw > 100_000_000_000 {
        Some(raw / 1_000)
    } else {
        Some(raw)
    }
}

/// Parse an ISO-8601 timestamp (e.g. `2026-12-22T20:20:07Z`, `2026-12-18T12:50:00.123Z`,
/// `2026-12-18T15:50:00+03:00`) into Unix epoch seconds.
pub fn parse_iso8601_epoch(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if let Some(sign) = rest.as_bytes().first().copied()
        && matches!(sign, b'+' | b'-')
    {
        let tz = &rest[1..];
        let (tz_h, tz_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse::<i64>().ok()?, tz[3..5].parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        let secs = tz_h * 3600 + tz_m * 60;
        if sign == b'+' { secs } else { -secs }
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second.min(59))
        - tz_offset_secs;
    Some(secs)
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's civil-from-days: convert days since 1970-01-01 back to `(year, month, day)`.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Convert Unix epoch seconds + timezone offset (seconds east of UTC) into `(hour, minute)` and day index.
fn local_day_hm(epoch_secs: i64, tz_offset_secs: i64) -> (i64, u32, u32) {
    let shifted = epoch_secs.saturating_add(tz_offset_secs);
    let day = shifted.div_euclid(86_400);
    let sec_of_day = shifted.rem_euclid(86_400) as u32;
    let hour = sec_of_day / 3_600;
    let minute = (sec_of_day % 3_600) / 60;
    (day, hour, minute)
}

/// Format a quota reset countdown in concise Turkish (e.g. `"2 sa 10 dk sonra"`, `"3 gün sonra"`).
pub fn format_reset_countdown_tr(resets_at_epoch: i64, now_epoch: i64) -> String {
    let diff = resets_at_epoch - now_epoch;
    if diff <= 0 {
        return String::new();
    }
    let total_mins = (diff + 30) / 60;
    if total_mins <= 1 {
        return "1 dk sonra".to_owned();
    }
    let days = total_mins / (60 * 24);
    let hours = (total_mins % (60 * 24)) / 60;
    let mins = total_mins % 60;
    if days >= 1 {
        format!("{days} gün sonra")
    } else if hours >= 1 {
        if mins == 0 {
            format!("{hours} sa sonra")
        } else {
            format!("{hours} sa {mins} dk sonra")
        }
    } else {
        format!("{mins} dk sonra")
    }
}

/// Format a `"son güncelleme HH:MM"` or `"eski · son güncelleme ..."` note in Turkish.
pub fn format_updated_note_tr(
    updated_at_epoch: i64,
    now_epoch: i64,
    tz_offset_secs: i64,
    stale: bool,
) -> String {
    let (u_day, u_h, u_m) = local_day_hm(updated_at_epoch, tz_offset_secs);
    let (n_day, _, _) = local_day_hm(now_epoch, tz_offset_secs);
    let time_part = if u_day == n_day {
        format!("{u_h:02}:{u_m:02}")
    } else if n_day - u_day == 1 {
        format!("dün {u_h:02}:{u_m:02}")
    } else if n_day > u_day {
        format!("{} gün önce", n_day - u_day)
    } else {
        format!("{u_h:02}:{u_m:02}")
    };
    if stale {
        format!("eski · son güncelleme {time_part}")
    } else {
        format!("son güncelleme {time_part}")
    }
}

/// Format a concise Turkish relative age string (e.g. `"az önce"`, `"12 dk önce"`, `"3 sa önce"`, `"2 gün önce"`).
pub fn format_age_short_tr(updated_at_epoch: i64, now_epoch: i64) -> String {
    let diff = now_epoch.saturating_sub(updated_at_epoch);
    if diff < 90 {
        return "az önce".to_owned();
    }
    let mins = diff / 60;
    if mins < 60 {
        return format!("{mins} dk önce");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours} sa önce");
    }
    let days = hours / 24;
    format!("{days} gün önce")
}

/// Query local timezone offset in seconds east of UTC (Windows kernel32; UTC fallback off-Windows).
#[cfg(windows)]
pub fn local_tz_offset_secs() -> i64 {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTimeWin,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTimeWin,
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
    unsafe {
        let mut info: TimeZoneInformation = std::mem::zeroed();
        let id = GetTimeZoneInformation(&mut info);
        if id == TIME_ZONE_ID_INVALID {
            return 0;
        }
        let total_bias_mins = match id {
            TIME_ZONE_ID_DAYLIGHT => info.bias.saturating_add(info.daylight_bias),
            TIME_ZONE_ID_STANDARD => info.bias.saturating_add(info.standard_bias),
            _ => info.bias,
        };
        // Windows Bias is UTC = local + bias => local = UTC - bias.
        -i64::from(total_bias_mins) * 60
    }
}

#[cfg(not(windows))]
pub fn local_tz_offset_secs() -> i64 {
    0
}
