//! Automations: work a channel's lead is given on a schedule, as "every Friday at 9, draft the weekly update".
//!
//! A schedule is kept in a small form that a person and a model both read and write (`packages/app/src/protocol.ts`
//! has it as `Schedule`). Its times are the computer's own local times: when it next runs is worked out here, in the
//! system's time zone, so a change of daylight-saving time neither skips a run nor runs it twice.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use crate::model::{Automation, Seat};

/// When an automation runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Schedule {
    /// Once, at a time in milliseconds since 1970, or at a random moment between `at` and `until`.
    Once {
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<i64>,
    },
    /// Every day at a local time, "09:00", or at a random moment between `time` and `until`.
    Daily {
        time: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    /// On some days of the week ("mon" … "sun") at a local time, or at a random moment between `time` and `until`.
    Weekly {
        days: Vec<String>,
        time: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    /// Every so many minutes, at least an hour.
    Every { minutes: u32 },
}

/// The days of the week as a schedule names them, Monday first.
pub const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/// The shortest an `every` schedule repeats in.
pub const FEWEST_MINUTES: u32 = 60;
/// The longest: four weeks.
pub const MOST_MINUTES: u32 = 4 * 7 * 24 * 60;
/// The longest title, in characters.
pub const LONGEST_TITLE: usize = 80;
/// The longest prompt, in characters.
pub const LONGEST_PROMPT: usize = 20_000;

/// What a schedule may look like, for what says one is wrong.
const FORMS: &str = "A schedule is {\"kind\":\"once\",\"at\":<ms>}, {\"kind\":\"daily\",\"time\":\"09:00\"}, \
                     {\"kind\":\"weekly\",\"days\":[\"fri\"],\"time\":\"09:00\"} or {\"kind\":\"every\",\"minutes\":120}. \
                     `daily`, `weekly` and `once` also take an optional `until` (\"08:00\", or ms for `once`) so each run starts at a different random time in that window; \
                     use it when asked for \"between\", \"around\", \"sometime\" or a random time.";

/// Reads a schedule written by a person or a model, or says what is wrong with it.
pub fn read(value: serde_json::Value) -> Result<Schedule, String> {
    // A model may write the object as a string of JSON.
    let value = match value {
        serde_json::Value::String(text) => serde_json::from_str(&text).map_err(|_| format!("That schedule cannot be read. {FORMS}"))?,
        value => value,
    };
    let schedule: Schedule = serde_json::from_value(value).map_err(|_| format!("That schedule cannot be read. {FORMS}"))?;
    schedule.checked()
}

/// A local time of day, "09:00" or "9:00".
fn time_of(text: &str) -> Result<NaiveTime, String> {
    let (hours, minutes) = text.trim().split_once(':').ok_or_else(|| format!("`{text}` is not a time: write it as 09:00."))?;
    let number =
        |part: &str| (!part.is_empty() && part.len() <= 2 && part.bytes().all(|digit| digit.is_ascii_digit())).then(|| part.parse::<u32>().ok()).flatten();
    match (number(hours), number(minutes).filter(|_| minutes.len() == 2)) {
        (Some(hours), Some(minutes)) => NaiveTime::from_hms_opt(hours, minutes, 0).ok_or_else(|| format!("`{text}` is not a time of day.")),
        _ => Err(format!("`{text}` is not a time: write it as 09:00.")),
    }
}

/// A day of the week, "fri" or "Friday".
fn day_of(text: &str) -> Result<usize, String> {
    const FULL: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    let lower = text.trim().to_ascii_lowercase();
    (0..7)
        .find(|day| DAYS[*day] == lower || FULL[*day] == lower)
        .ok_or_else(|| format!("`{text}` is not a day of the week: write mon, tue, wed, thu, fri, sat or sun."))
}

impl Schedule {
    /// The schedule in its one written form, its times as "09:00" and its days in the week's order, or what is wrong
    /// with it.
    pub fn checked(self) -> Result<Schedule, String> {
        let time = |text: &str| time_of(text).map(|time| time.format("%H:%M").to_string());
        let window_end = |start: &str, until: Option<String>| -> Result<Option<String>, String> {
            match until {
                None => Ok(None),
                Some(end) => {
                    let end = time(&end)?;
                    Ok((end != start).then_some(end))
                }
            }
        };
        match self {
            Schedule::Once { at, until } if at > 0 => {
                if until.is_some_and(|end| end <= at) {
                    return Err("A one-time window's `until` must be after `at`.".to_owned());
                }
                Ok(Schedule::Once { at, until })
            }
            Schedule::Once { .. } => Err("A one-time schedule needs `at`, in milliseconds since 1970.".to_owned()),
            Schedule::Daily { time: at, until } => {
                let start = time(&at)?;
                let until = window_end(&start, until)?;
                Ok(Schedule::Daily { time: start, until })
            }
            Schedule::Weekly { days, time: at, until } => {
                let mut picked = [false; 7];
                for day in &days {
                    picked[day_of(day)?] = true;
                }
                let days: Vec<String> = DAYS.iter().zip(picked).filter(|(_, on)| *on).map(|(day, _)| (*day).to_owned()).collect();
                if days.is_empty() {
                    return Err("A weekly schedule needs at least one day.".to_owned());
                }
                let start = time(&at)?;
                let until = window_end(&start, until)?;
                Ok(Schedule::Weekly { days, time: start, until })
            }
            Schedule::Every { minutes } if (FEWEST_MINUTES..=MOST_MINUTES).contains(&minutes) => Ok(Schedule::Every { minutes }),
            Schedule::Every { .. } => {
                Err(format!("A repeating schedule runs every {FEWEST_MINUTES} minutes at the most often, and every four weeks at the least."))
            }
        }
    }
}

/// Says what is wrong with an automation's title or prompt, if anything is. Returns them trimmed.
pub fn check_words(title: &str, prompt: &str) -> Result<(String, String), String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("Give the automation a title.".to_owned());
    }
    if title.chars().count() > LONGEST_TITLE {
        return Err(format!("An automation's title can be at most {LONGEST_TITLE} characters."));
    }
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Say what the automation is to do.".to_owned());
    }
    if prompt.chars().count() > LONGEST_PROMPT {
        return Err(format!("An automation's prompt can be at most {LONGEST_PROMPT} characters."));
    }
    Ok((title, prompt.to_owned()))
}

/// The instant a local date and time is in `zone`. A time a change to daylight-saving time skips is moved on by the
/// change, as 2:30 on the night the clocks go from 2:00 to 3:00 is 3:30; a time it repeats is its first.
fn instant<Tz: TimeZone>(zone: &Tz, local: NaiveDateTime) -> Option<i64> {
    if let Some(at) = zone.from_local_datetime(&local).earliest() {
        return Some(at.timestamp_millis());
    }
    // In a gap: read it on the offset from before the change.
    (1..=4).find_map(|hours| zone.from_local_datetime(&(local - Duration::hours(hours))).earliest().map(|at| (at + Duration::hours(hours)).timestamp_millis()))
}

/// Uniform random fraction in `[0.0, 1.0)`.
fn random_fraction() -> f64 {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("the system has no source of random numbers");
    (u64::from_le_bytes(bytes) >> 11) as f64 / ((1u64 << 53) as f64)
}

/// Picks a moment in `[lo, hi]` from a fraction `draw` in `0.0..=1.0`.
fn draw_in(lo: i64, hi: i64, draw: f64) -> i64 {
    let hi = hi.max(lo);
    let span = hi - lo;
    let offset = ((span as f64) * draw.clamp(0.0, 1.0)).round() as i64;
    (lo + offset).clamp(lo, hi)
}

/// When a schedule next runs after `after`, in milliseconds since 1970, with its times local to `zone`, using `draw`
/// (a fraction in `0.0..=1.0`) for any time window. A window that already ran (`last_run` inside `[start, end]`) is
/// skipped so a schedule never runs twice in the same window. None for a one-time schedule whose time has passed.
pub fn next_run_in_with<Tz: TimeZone>(schedule: &Schedule, after: i64, last_run: Option<i64>, zone: &Tz, draw: f64) -> Option<i64> {
    let on = |days: &[usize], time: &str, until: Option<&str>| {
        let start_time = time_of(time).ok()?;
        let end_time = match until {
            Some(text) => {
                let end = time_of(text).ok()?;
                (end != start_time).then_some(end)
            }
            None => None,
        };
        let today: NaiveDate = DateTime::from_timestamp_millis(after)?.with_timezone(zone).date_naive();
        (-1..=8)
            .filter_map(|ahead| today.checked_add_signed(Duration::days(ahead)))
            .filter(|date| days.contains(&(date.weekday().num_days_from_monday() as usize)))
            .filter_map(|date| {
                let start = instant(zone, date.and_time(start_time))?;
                let end = match end_time {
                    None => start,
                    Some(end_time) => {
                        let end_date = if end_time < start_time { date.checked_add_signed(Duration::days(1))? } else { date };
                        instant(zone, end_date.and_time(end_time))?.max(start)
                    }
                };
                Some((start, end))
            })
            .find_map(|(start, end)| {
                if end <= after {
                    return None;
                }
                if end > start && last_run.is_some_and(|ran| ran >= start && ran <= end) {
                    return None;
                }
                let lo = if end > start { start.max(after + 1) } else { start };
                Some(draw_in(lo, end, draw))
            })
    };
    match schedule {
        Schedule::Once { at, until: None } => (*at > after).then_some(*at),
        Schedule::Once { at, until: Some(end) } => {
            if *end <= *at || *end <= after {
                return None;
            }
            if last_run.is_some_and(|ran| ran >= *at && ran <= *end) {
                return None;
            }
            Some(draw_in((*at).max(after + 1), *end, draw))
        }
        Schedule::Every { minutes } => Some(after + i64::from(*minutes) * 60_000),
        Schedule::Daily { time, until } => on(&[0, 1, 2, 3, 4, 5, 6], time, until.as_deref()),
        Schedule::Weekly { days, time, until } => {
            let days: Vec<usize> = days.iter().filter_map(|day| day_of(day).ok()).collect();
            on(&days, time, until.as_deref())
        }
    }
}

/// When a schedule next runs after `after`, in milliseconds since 1970, with its times local to `zone`. None for a
/// one-time schedule whose time has passed.
pub fn next_run_in<Tz: TimeZone>(schedule: &Schedule, after: i64, zone: &Tz) -> Option<i64> {
    next_run_in_with(schedule, after, None, zone, random_fraction())
}

/// When a schedule next runs after `after`, on this computer's clock, skipping any window that already ran at
/// `last_run`.
pub fn next_run_after(schedule: &Schedule, after: i64, last_run: Option<i64>) -> Option<i64> {
    next_run_in_with(schedule, after, last_run, &Local, random_fraction())
}

/// When a schedule next runs after `after`, on this computer's clock.
pub fn next_run(schedule: &Schedule, after: i64) -> Option<i64> {
    next_run_after(schedule, after, None)
}

/// "9:00 AM".
fn clock_words(time: NaiveTime) -> String {
    let (pm, hour) = time.hour12();
    format!("{hour}:{:02} {}", time.minute(), if pm { "PM" } else { "AM" })
}

/// "7:00 and 8:00 AM" when both are in the same half of the day, "11:30 AM and 1:00 PM" otherwise.
fn range_words(start: NaiveTime, end: NaiveTime) -> String {
    let (pm1, h1) = start.hour12();
    let (pm2, _) = end.hour12();
    if pm1 == pm2 {
        format!("{h1}:{:02} and {}", start.minute(), clock_words(end))
    } else {
        format!("{} and {}", clock_words(start), clock_words(end))
    }
}

const DAY_NAMES: [&str; 7] = ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"];

/// A schedule in words, as the interface says it: "Fridays at 9:00 AM", "Every day between 7:00 and 8:00 AM",
/// "Every 2 hours", "Once, Dec 19 between 3:00 and 4:00 PM".
pub fn words_in<Tz: TimeZone>(schedule: &Schedule, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let when = |text: &str, until: Option<&str>| match until.filter(|end| *end != text) {
        Some(end) => match (time_of(text), time_of(end)) {
            (Ok(start), Ok(end)) => format!("between {}", range_words(start, end)),
            _ => format!("between {text} and {end}"),
        },
        None => format!("at {}", time_of(text).map(clock_words).unwrap_or_else(|_| text.to_owned())),
    };
    match schedule {
        Schedule::Once { at, until } => match DateTime::from_timestamp_millis(*at) {
            Some(start) => {
                let start = start.with_timezone(zone);
                match until.filter(|end| *end > *at).and_then(DateTime::from_timestamp_millis) {
                    Some(end) => {
                        let end = end.with_timezone(zone);
                        format!("Once, {} between {}", start.format("%b %-d"), range_words(start.time(), end.time()))
                    }
                    None => format!("Once, {} at {}", start.format("%b %-d"), clock_words(start.time())),
                }
            }
            None => "Once".to_owned(),
        },
        Schedule::Daily { time: at, until } => format!("Every day {}", when(at, until.as_deref())),
        Schedule::Weekly { days, time: at, until } => {
            let picked: Vec<usize> = days.iter().filter_map(|day| day_of(day).ok()).collect();
            let named = match picked.as_slice() {
                [0, 1, 2, 3, 4] => "Weekdays".to_owned(),
                [5, 6] => "Weekends".to_owned(),
                [0, 1, 2, 3, 4, 5, 6] => "Every day".to_owned(),
                _ => {
                    let names: Vec<&str> = picked.iter().map(|day| DAY_NAMES[*day]).collect();
                    match names.as_slice() {
                        [one] => (*one).to_owned(),
                        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
                        [] => "Never".to_owned(),
                    }
                }
            };
            format!("{named} {}", when(at, until.as_deref()))
        }
        Schedule::Every { minutes } if minutes % 60 == 0 => match minutes / 60 {
            1 => "Every hour".to_owned(),
            hours => format!("Every {hours} hours"),
        },
        Schedule::Every { minutes } => format!("Every {minutes} minutes"),
    }
}

/// A time to come, in words: "Fri, Dec 18 at 9:00 AM".
pub fn when_in<Tz: TimeZone>(at: i64, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match DateTime::from_timestamp_millis(at) {
        Some(at) => {
            let at = at.with_timezone(zone);
            format!("{} at {}", at.format("%a, %b %-d"), clock_words(at.time()))
        }
        None => "never".to_owned(),
    }
}

/// Reads a model runner (`Seat`) written by a person or a model, or returns `None` for the channel's team.
pub fn read_model(value: serde_json::Value) -> Result<Option<Seat>, String> {
    let value = match value {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::String(text) if text.trim().is_empty() => return Ok(None),
        serde_json::Value::String(text) => serde_json::from_str(&text)
            .map_err(|_| "That model cannot be read. Use {\"provider\":\"claude\",\"model\":\"...\"} with an optional \"effort\".".to_owned())?,
        value => value,
    };
    if value.is_null() {
        return Ok(None);
    }
    let mut seat: Seat = serde_json::from_value(value)
        .map_err(|_| "That model cannot be read. Use {\"provider\":\"claude\",\"model\":\"...\"} with an optional \"effort\".".to_owned())?;
    seat.model = seat.model.trim().to_owned();
    if seat.model.is_empty() {
        return Err("Choose a model id.".to_owned());
    }
    seat.effort = seat.effort.trim().to_owned();
    if seat.effort.is_empty() {
        seat.effort = crate::model::DEFAULT.to_owned();
    }
    Ok(Some(seat))
}

/// An automation in one line, as the lead reads it: its id, title, schedule, runner and next run.
pub fn line(automation: &Automation) -> String {
    let next = if automation.paused { "paused".to_owned() } else { format!("next {}", when_in(automation.next_run, &Local)) };
    let skills = if automation.skills.is_empty() { String::new() } else { format!(", with the skills {}", automation.skills.join(", ")) };
    let runner = match &automation.model {
        Some(seat) => format!(", on {} {}", seat.provider.as_str(), seat.model),
        None => String::new(),
    };
    format!("{} '{}': {}, {next}{runner}{skills}", automation.id, automation.title, words_in(&automation.schedule, &Local))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::New_York;
    use serde_json::json;

    fn local(zone: &chrono_tz::Tz, text: &str) -> i64 {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
        zone.from_local_datetime(&naive).earliest().unwrap().timestamp_millis()
    }

    fn shown(zone: &chrono_tz::Tz, at: i64) -> String {
        DateTime::from_timestamp_millis(at).unwrap().with_timezone(zone).format("%a %Y-%m-%d %H:%M %Z").to_string()
    }

    #[test]
    fn schedules_are_read_in_one_form_and_checked() {
        let daily = read(json!({"kind": "daily", "time": "9:00"})).unwrap();
        assert_eq!(daily, Schedule::Daily { time: "09:00".into(), until: None });
        // Old kept schedules serialize without `until`.
        assert_eq!(serde_json::to_value(&daily).unwrap(), json!({"kind": "daily", "time": "09:00"}));
        assert_eq!(
            read(json!({"kind": "daily", "time": "7:00", "until": "8:00"})).unwrap(),
            Schedule::Daily { time: "07:00".into(), until: Some("08:00".into()) }
        );
        // `until` equal to `time` drops the window.
        assert_eq!(read(json!({"kind": "daily", "time": "7:00", "until": "07:00"})).unwrap(), Schedule::Daily { time: "07:00".into(), until: None });
        // Past-midnight window is kept as written.
        assert_eq!(
            read(json!({"kind": "daily", "time": "23:00", "until": "1:00"})).unwrap(),
            Schedule::Daily { time: "23:00".into(), until: Some("01:00".into()) }
        );
        assert_eq!(
            read(json!({"kind": "weekly", "days": ["Friday", "mon", "fri"], "time": "17:30"})).unwrap(),
            Schedule::Weekly { days: vec!["mon".into(), "fri".into()], time: "17:30".into(), until: None }
        );
        assert_eq!(
            read(json!({"kind": "weekly", "days": ["fri"], "time": "11:30", "until": "13:00"})).unwrap(),
            Schedule::Weekly { days: vec!["fri".into()], time: "11:30".into(), until: Some("13:00".into()) }
        );
        assert_eq!(read(json!("{\"kind\":\"every\",\"minutes\":120}")).unwrap(), Schedule::Every { minutes: 120 });
        let once = read(json!({"kind": "once", "at": 1_800_000_000_000_i64})).unwrap();
        assert_eq!(once, Schedule::Once { at: 1_800_000_000_000, until: None });
        assert_eq!(serde_json::to_value(&once).unwrap(), json!({"kind": "once", "at": 1_800_000_000_000_i64}));
        assert_eq!(
            read(json!({"kind": "once", "at": 1_800_000_000_000_i64, "until": 1_800_003_600_000_i64})).unwrap(),
            Schedule::Once { at: 1_800_000_000_000, until: Some(1_800_003_600_000) }
        );
        for bad in [
            json!({"kind": "daily", "time": "25:00"}),
            json!({"kind": "daily", "time": "07:00", "until": "25:00"}),
            json!({"kind": "daily", "time": "9"}),
            json!({"kind": "daily", "time": "09:5"}),
            json!({"kind": "daily"}),
            json!({"kind": "weekly", "days": [], "time": "09:00"}),
            json!({"kind": "weekly", "days": ["funday"], "time": "09:00"}),
            json!({"kind": "weekly", "days": ["fr"], "time": "09:00"}),
            json!({"kind": "every", "minutes": 59}),
            json!({"kind": "every", "minutes": MOST_MINUTES + 1}),
            json!({"kind": "once", "at": 0}),
            json!({"kind": "once", "at": 1_800_000_000_000_i64, "until": 1_800_000_000_000_i64}),
            json!({"kind": "once", "at": 1_800_000_000_000_i64, "until": 1_799_999_999_999_i64}),
            json!({"kind": "hourly"}),
            json!("every friday"),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad} was taken");
        }
        assert!(read(json!({"kind": "cron"})).unwrap_err().contains("{\"kind\":\"daily\",\"time\":\"09:00\"}"));
        assert!(check_words("  Weekly   update ", " Draft it. ").is_ok_and(|(title, prompt)| title == "Weekly update" && prompt == "Draft it."));
        assert!(check_words(" ", "Draft it.").is_err());
        assert!(check_words("Weekly", "  ").is_err());
        assert!(check_words(&"x".repeat(81), "Draft it.").is_err());
    }

    #[test]
    fn each_kind_runs_next_at_its_local_time() {
        let zone = New_York;
        // Tuesday 15 December 2026, 10:00 in New York.
        let now = local(&zone, "2026-12-15 10:00");
        let daily = |time: &str| next_run_in(&Schedule::Daily { time: time.into(), until: None }, now, &zone).map(|at| shown(&zone, at));
        assert_eq!(daily("09:00").as_deref(), Some("Wed 2026-12-16 09:00 EST"));
        assert_eq!(daily("10:30").as_deref(), Some("Tue 2026-12-15 10:30 EST"));
        // Exactly now has run: the next is tomorrow's.
        assert_eq!(daily("10:00").as_deref(), Some("Wed 2026-12-16 10:00 EST"));

        let weekly = |days: &[&str], time: &str, after: i64| {
            let schedule = Schedule::Weekly { days: days.iter().map(|day| (*day).to_owned()).collect(), time: time.into(), until: None };
            shown(&zone, next_run_in(&schedule, after, &zone).unwrap())
        };
        assert_eq!(weekly(&["fri"], "09:00", now), "Fri 2026-12-18 09:00 EST");
        // Across the week's end: from Saturday the next Monday, and from Friday after its time the Friday after.
        assert_eq!(weekly(&["mon"], "09:00", local(&zone, "2026-12-19 12:00")), "Mon 2026-12-21 09:00 EST");
        assert_eq!(weekly(&["fri"], "09:00", local(&zone, "2026-12-18 09:00")), "Fri 2026-12-25 09:00 EST");
        assert_eq!(weekly(&["tue"], "09:00", now), "Tue 2026-12-22 09:00 EST");
        assert_eq!(weekly(&["sun", "wed"], "08:00", local(&zone, "2026-12-31 23:00")), "Sun 2027-01-03 08:00 EST");

        assert_eq!(next_run_in(&Schedule::Every { minutes: 120 }, now, &zone), Some(now + 7_200_000));
        assert_eq!(next_run_in(&Schedule::Once { at: now + 1, until: None }, now, &zone), Some(now + 1));
        assert_eq!(next_run_in(&Schedule::Once { at: now, until: None }, now, &zone), None);
    }

    #[test]
    fn windowed_schedules_draw_within_bounds_and_skip_used_windows() {
        let zone = New_York;
        let morning = Schedule::Daily { time: "07:00".into(), until: Some("08:00".into()) };
        let before = local(&zone, "2026-12-15 06:00");
        assert_eq!(shown(&zone, next_run_in_with(&morning, before, None, &zone, 0.0).unwrap()), "Tue 2026-12-15 07:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&morning, before, None, &zone, 0.5).unwrap()), "Tue 2026-12-15 07:30 EST");
        assert_eq!(shown(&zone, next_run_in_with(&morning, before, None, &zone, 1.0).unwrap()), "Tue 2026-12-15 08:00 EST");

        // In the middle of today's window: if it has not run yet, draw from what is left; if it has, move to tomorrow.
        let mid = local(&zone, "2026-12-15 07:20");
        assert_eq!(next_run_in_with(&morning, mid, None, &zone, 0.0), Some(mid + 1));
        assert_eq!(shown(&zone, next_run_in_with(&morning, mid, None, &zone, 1.0).unwrap()), "Tue 2026-12-15 08:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&morning, mid, Some(mid), &zone, 0.0).unwrap()), "Wed 2026-12-16 07:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&morning, mid, Some(local(&zone, "2026-12-15 07:05")), &zone, 1.0).unwrap()), "Wed 2026-12-16 08:00 EST");

        // Window past midnight belongs to the day it starts on.
        let friday_night = Schedule::Weekly { days: vec!["fri".into()], time: "23:00".into(), until: Some("01:00".into()) };
        let fri_noon = local(&zone, "2026-12-18 12:00");
        assert_eq!(shown(&zone, next_run_in_with(&friday_night, fri_noon, None, &zone, 0.0).unwrap()), "Fri 2026-12-18 23:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&friday_night, fri_noon, None, &zone, 0.5).unwrap()), "Sat 2026-12-19 00:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&friday_night, fri_noon, None, &zone, 1.0).unwrap()), "Sat 2026-12-19 01:00 EST");
        // Saturday 00:30 is still inside Friday's 23:00–01:00 window if it has not run yet, and skips to next Friday if it has.
        let sat_early = local(&zone, "2026-12-19 00:30");
        assert_eq!(next_run_in_with(&friday_night, sat_early, None, &zone, 0.0), Some(sat_early + 1));
        assert_eq!(shown(&zone, next_run_in_with(&friday_night, sat_early, None, &zone, 1.0).unwrap()), "Sat 2026-12-19 01:00 EST");
        assert_eq!(
            shown(&zone, next_run_in_with(&friday_night, sat_early, Some(local(&zone, "2026-12-18 23:45")), &zone, 0.0).unwrap()),
            "Fri 2026-12-25 23:00 EST"
        );

        // Once with a window: `at` may already have begun if `until` is still ahead.
        let once = Schedule::Once { at: local(&zone, "2026-12-19 15:00"), until: Some(local(&zone, "2026-12-19 16:00")) };
        assert_eq!(shown(&zone, next_run_in_with(&once, local(&zone, "2026-12-19 14:00"), None, &zone, 0.0).unwrap()), "Sat 2026-12-19 15:00 EST");
        assert_eq!(shown(&zone, next_run_in_with(&once, local(&zone, "2026-12-19 14:00"), None, &zone, 1.0).unwrap()), "Sat 2026-12-19 16:00 EST");
        let during = local(&zone, "2026-12-19 15:30");
        assert_eq!(next_run_in_with(&once, during, None, &zone, 0.0), Some(during + 1));
        assert_eq!(shown(&zone, next_run_in_with(&once, during, None, &zone, 1.0).unwrap()), "Sat 2026-12-19 16:00 EST");
        assert_eq!(next_run_in_with(&once, local(&zone, "2026-12-19 16:00"), None, &zone, 0.0), None);

        // Random draws vary across tries and stay inside the window.
        let lo = local(&zone, "2026-12-15 07:00");
        let hi = local(&zone, "2026-12-15 08:00");
        let draws: std::collections::HashSet<i64> = (0..24)
            .map(|_| {
                let at = next_run_in(&morning, before, &zone).unwrap();
                assert!((lo..=hi).contains(&at), "{at} outside [{lo}, {hi}]");
                at
            })
            .collect();
        assert!(draws.len() > 1, "expected random draws to differ");
    }

    /// The clocks go forward at 2:00 on 8 March 2026 and back at 2:00 on 1 November 2026 in New York. A daily run stays
    /// at its local time across both, a run in the hour that is skipped runs once just after it, and a run in the hour
    /// that comes twice runs once.
    #[test]
    fn a_change_of_daylight_saving_time_neither_skips_nor_repeats_a_run() {
        let zone = New_York;
        let runs = |schedule: &Schedule, from: &str, count: usize| {
            let mut at = local(&zone, from);
            (0..count)
                .map(|_| {
                    at = next_run_in(schedule, at, &zone).unwrap();
                    shown(&zone, at)
                })
                .collect::<Vec<_>>()
        };
        let daily = |time: &str| Schedule::Daily { time: time.into(), until: None };
        assert_eq!(runs(&daily("09:00"), "2026-03-06 12:00", 3), ["Sat 2026-03-07 09:00 EST", "Sun 2026-03-08 09:00 EDT", "Mon 2026-03-09 09:00 EDT"]);
        assert_eq!(runs(&daily("02:30"), "2026-03-07 12:00", 2), ["Sun 2026-03-08 03:30 EDT", "Mon 2026-03-09 02:30 EDT"]);
        assert_eq!(runs(&daily("01:30"), "2026-10-31 12:00", 2), ["Sun 2026-11-01 01:30 EDT", "Mon 2026-11-02 01:30 EST"]);
        assert_eq!(runs(&daily("09:00"), "2026-10-31 12:00", 2), ["Sun 2026-11-01 09:00 EST", "Mon 2026-11-02 09:00 EST"]);
        let sundays = Schedule::Weekly { days: vec!["sun".into()], time: "02:30".into(), until: None };
        assert_eq!(runs(&sundays, "2026-03-01 12:00", 2), ["Sun 2026-03-08 03:30 EDT", "Sun 2026-03-15 02:30 EDT"]);

        // Windowed schedules handle DST gaps through `instant` for both ends.
        let gap_window = Schedule::Daily { time: "02:15".into(), until: Some("02:45".into()) };
        let eve = local(&zone, "2026-03-07 12:00");
        assert_eq!(shown(&zone, next_run_in_with(&gap_window, eve, None, &zone, 0.0).unwrap()), "Sun 2026-03-08 03:15 EDT");
        assert_eq!(shown(&zone, next_run_in_with(&gap_window, eve, None, &zone, 1.0).unwrap()), "Sun 2026-03-08 03:45 EDT");
        let across_gap = Schedule::Daily { time: "01:30".into(), until: Some("03:30".into()) };
        assert_eq!(shown(&zone, next_run_in_with(&across_gap, eve, None, &zone, 0.0).unwrap()), "Sun 2026-03-08 01:30 EST");
        assert_eq!(shown(&zone, next_run_in_with(&across_gap, eve, None, &zone, 0.5).unwrap()), "Sun 2026-03-08 03:00 EDT");
        assert_eq!(shown(&zone, next_run_in_with(&across_gap, eve, None, &zone, 1.0).unwrap()), "Sun 2026-03-08 03:30 EDT");
    }

    #[test]
    fn schedules_are_said_in_words() {
        let zone = New_York;
        let weekly = |days: &[&str], time: &str| {
            words_in(&Schedule::Weekly { days: days.iter().map(|day| (*day).to_owned()).collect(), time: time.into(), until: None }, &zone)
        };
        assert_eq!(weekly(&["fri"], "09:00"), "Fridays at 9:00 AM");
        assert_eq!(weekly(&["mon", "wed"], "13:05"), "Mondays and Wednesdays at 1:05 PM");
        assert_eq!(weekly(&["mon", "tue", "wed", "thu", "fri"], "00:15"), "Weekdays at 12:15 AM");
        assert_eq!(words_in(&Schedule::Daily { time: "08:30".into(), until: None }, &zone), "Every day at 8:30 AM");
        assert_eq!(words_in(&Schedule::Daily { time: "07:00".into(), until: Some("08:00".into()) }, &zone), "Every day between 7:00 and 8:00 AM");
        assert_eq!(
            words_in(&Schedule::Weekly { days: vec!["fri".into()], time: "11:30".into(), until: Some("13:00".into()) }, &zone),
            "Fridays between 11:30 AM and 1:00 PM"
        );
        assert_eq!(words_in(&Schedule::Daily { time: "23:00".into(), until: Some("01:00".into()) }, &zone), "Every day between 11:00 PM and 1:00 AM");
        assert_eq!(words_in(&Schedule::Every { minutes: 120 }, &zone), "Every 2 hours");
        assert_eq!(words_in(&Schedule::Every { minutes: 60 }, &zone), "Every hour");
        assert_eq!(words_in(&Schedule::Every { minutes: 90 }, &zone), "Every 90 minutes");
        assert_eq!(words_in(&Schedule::Once { at: local(&zone, "2026-12-19 15:00"), until: None }, &zone), "Once, Dec 19 at 3:00 PM");
        assert_eq!(
            words_in(&Schedule::Once { at: local(&zone, "2026-12-19 15:00"), until: Some(local(&zone, "2026-12-19 16:00")) }, &zone),
            "Once, Dec 19 between 3:00 and 4:00 PM"
        );
        assert_eq!(when_in(local(&zone, "2026-12-18 09:00"), &zone), "Fri, Dec 18 at 9:00 AM");
    }

    #[test]
    fn model_runner_is_read_and_shown_in_line() {
        assert_eq!(read_model(json!(null)).unwrap(), None);
        assert_eq!(read_model(json!("")).unwrap(), None);
        let seat = read_model(json!({"provider": "claude", "model": "claude-sonnet-4-5", "effort": "high"})).unwrap().unwrap();
        assert_eq!(seat.provider, crate::model::ProviderId::Claude);
        assert_eq!(seat.model, "claude-sonnet-4-5");
        assert_eq!(seat.effort, "high");
        assert!(read_model(json!({"provider": "claude", "model": "  "})).is_err());
        assert!(read_model(json!({"provider": "bogus", "model": "m"})).is_err());
        let from_str = read_model(json!("{\"provider\":\"codex\",\"model\":\"gpt-5\"}")).unwrap().unwrap();
        assert_eq!(from_str.provider, crate::model::ProviderId::Codex);
        assert_eq!(from_str.effort, crate::model::DEFAULT);
        let auto = Automation {
            id: "a1".into(),
            channel_id: "c1".into(),
            title: "Check".into(),
            prompt: "Run.".into(),
            schedule: Schedule::Daily { time: "07:00".into(), until: None },
            skills: Vec::new(),
            model: Some(seat),
            last_channel_id: None,
            next_run: 0,
            last_run: None,
            paused: false,
            created_at: 0,
        };
        assert!(line(&auto).contains("on claude claude-sonnet-4-5"), "{}", line(&auto));
    }
}
