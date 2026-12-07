//! When a schedule verifies (J-SET-SCHEDULES): on chosen days of the week at one time of day, in
//! the system's time zone as it is when the time is read. Pure: every function takes the instant
//! and the zone it reads, so tests name both and never wait (TEST-CONTROLLED-TIME).
use jiff::{
    Timestamp, Zoned,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{collections::BTreeSet, fmt, str::FromStr};

/// A day of the week, Monday first, as a person picks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

const WEEK: [Day; 7] = [
    Day::Mon,
    Day::Tue,
    Day::Wed,
    Day::Thu,
    Day::Fri,
    Day::Sat,
    Day::Sun,
];
const WEEKDAYS: [Day; 5] = [Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri];
const WEEKEND: [Day; 2] = [Day::Sat, Day::Sun];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl Day {
    fn of(weekday: Weekday) -> Self {
        WEEK[usize::from(weekday.to_monday_zero_offset().unsigned_abs())]
    }

    /// Its three letters, as a schedule and a time name it.
    pub fn short(self) -> &'static str {
        match self {
            Self::Mon => "Mon",
            Self::Tue => "Tue",
            Self::Wed => "Wed",
            Self::Thu => "Thu",
            Self::Fri => "Fri",
            Self::Sat => "Sat",
            Self::Sun => "Sun",
        }
    }
}

/// A time of day to the minute, `09:00`: on the wire and in the saved file as that text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct At {
    hour: i8,
    minute: i8,
}

impl FromStr for At {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let refused = || format!("`{text}` is not a time of day: write it as 09:00.");
        let (hour, minute) = text.trim().split_once(':').ok_or_else(refused)?;
        let number = |part: &str, below: i8| {
            (part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse::<i8>().ok())
                .flatten()
                .filter(|value| *value < below)
        };
        match (number(hour, 24), number(minute, 60)) {
            (Some(hour), Some(minute)) => Ok(Self { hour, minute }),
            _ => Err(refused()),
        }
    }
}

impl TryFrom<String> for At {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<At> for String {
    fn from(at: At) -> Self {
        at.to_string()
    }
}

impl fmt::Display for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// The days and the time of day a schedule verifies at; at least one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Saved", into = "Saved")]
pub struct Rule {
    days: BTreeSet<Day>,
    at: At,
}

/// A rule as it is written down, checked when read back.
#[derive(Serialize, Deserialize)]
struct Saved {
    days: BTreeSet<Day>,
    at: At,
}

impl TryFrom<Saved> for Rule {
    type Error = String;
    fn try_from(saved: Saved) -> Result<Self, String> {
        Self::new(saved.days, saved.at)
    }
}

impl From<Rule> for Saved {
    fn from(rule: Rule) -> Self {
        Self {
            days: rule.days,
            at: rule.at,
        }
    }
}

impl Rule {
    pub fn new(days: impl IntoIterator<Item = Day>, at: At) -> Result<Self, String> {
        let days: BTreeSet<Day> = days.into_iter().collect();
        if days.is_empty() {
            return Err("Choose at least one day.".into());
        }
        Ok(Self { days, at })
    }

    pub fn days(&self) -> impl Iterator<Item = Day> + '_ {
        self.days.iter().copied()
    }

    pub fn at(&self) -> At {
        self.at
    }

    /// The first time this rule names strictly after `after`, in `zone`. A time the clock skips
    /// that day (a daylight-saving gap) falls just after the gap; a time it repeats falls once,
    /// at its first occurrence. `None` only past the calendar's end.
    pub fn next(&self, after: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        let start = after.to_zoned(zone.clone()).date();
        std::iter::successors(Some(start), |date| date.tomorrow().ok())
            // A week from `start` holds every chosen day, a time after `after` among them.
            .take(8)
            .filter(|date| self.days.contains(&Day::of(date.weekday())))
            .filter_map(|date| self.on(date, zone))
            .find(|time| *time > after)
    }

    /// The times this rule names in (`from`, `to`], oldest first.
    pub fn between(
        &self,
        from: Timestamp,
        to: Timestamp,
        zone: &TimeZone,
    ) -> impl Iterator<Item = Timestamp> {
        std::iter::successors(self.next(from, zone), move |time| self.next(*time, zone))
            .take_while(move |time| *time <= to)
    }

    fn on(&self, date: Date, zone: &TimeZone) -> Option<Timestamp> {
        date.at(self.at.hour, self.at.minute, 0, 0)
            .to_zoned(zone.clone())
            .ok()
            .map(|time| time.timestamp())
    }

    /// How a person reads it: `Every day at 09:00`, `Weekdays at 09:00`, `Mon, Thu at 18:30`.
    pub fn describe(&self) -> String {
        let days = if self.days.len() == WEEK.len() {
            "Every day".to_owned()
        } else if self.days.iter().eq(WEEKDAYS.iter()) {
            "Weekdays".to_owned()
        } else if self.days.iter().eq(WEEKEND.iter()) {
            "Weekends".to_owned()
        } else {
            self.days
                .iter()
                .map(|day| day.short())
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!("{days} at {}", self.at)
    }
}

/// How `time` reads beside `now`, both in `zone`: `Today 09:00`, `Tomorrow 09:00`, `Yesterday
/// 09:00`, the day's name within the coming week (`Tue 09:00`), else the date (`Dec 9 09:00`,
/// with the year when it is not this year's).
pub fn when(time: Timestamp, now: Timestamp, zone: &TimeZone) -> String {
    let time = time.to_zoned(zone.clone());
    let today = now.to_zoned(zone.clone()).date();
    let date = time.date();
    let clock = format!("{:02}:{:02}", time.hour(), time.minute());
    let near = |days: i32| {
        today
            .checked_add(jiff::Span::new().days(days))
            .is_ok_and(|day| day == date)
    };
    let day = if date == today {
        "Today".to_owned()
    } else if near(1) {
        "Tomorrow".to_owned()
    } else if near(-1) {
        "Yesterday".to_owned()
    } else if (2..7).any(near) {
        Day::of(date.weekday()).short().to_owned()
    } else {
        month_day(&time, date.year() != today.year())
    };
    format!("{day} {clock}")
}

fn month_day(time: &Zoned, year: bool) -> String {
    let month = MONTHS[usize::from(time.month().unsigned_abs()) - 1];
    if year {
        format!("{month} {}, {}", time.day(), time.year())
    } else {
        format!("{month} {}", time.day())
    }
}
