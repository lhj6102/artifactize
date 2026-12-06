//! Schedules against named instants and time zones: nothing here reads the host's clock or
//! waits (TEST-CONTROLLED-TIME, P-TEST-NO-TIMING).
use super::{
    Clock, Schedules,
    kept::{Due, Edit, Ended, Entry, Fix, GRACE, HISTORY, Happened, Kept, ScheduleId},
    rule::{At, Day, Rule, when},
    store::Store,
};
use crate::browse::{BranchKey, PathKey};
use jiff::{Timestamp, civil::date, tz::TimeZone};
use std::sync::{Arc, Mutex};

/// Seoul: no daylight saving, nine hours ahead of UTC.
fn seoul() -> TimeZone {
    TimeZone::fixed(jiff::tz::offset(9))
}

/// New York's rules, written out: clocks go forward at 02:00 on the second Sunday of March and
/// back at 02:00 on the first Sunday of November.
fn new_york() -> TimeZone {
    TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap()
}

/// The instant of a wall-clock time in `zone`.
fn at(zone: &TimeZone, y: i16, m: i8, d: i8, h: i8, min: i8) -> Timestamp {
    date(y, m, d)
        .at(h, min, 0, 0)
        .to_zoned(zone.clone())
        .unwrap()
        .timestamp()
}

fn every(days: &[Day], time: &str) -> Rule {
    Rule::new(days.iter().copied(), time.parse().unwrap()).unwrap()
}

const EVERY_DAY: [Day; 7] = [
    Day::Mon,
    Day::Tue,
    Day::Wed,
    Day::Thu,
    Day::Fri,
    Day::Sat,
    Day::Sun,
];
const WEEKDAYS: [Day; 5] = [Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri];

fn branch() -> BranchKey {
    BranchKey::Folder {
        path: PathKey::new(std::path::Path::new("/work/shop")),
    }
}

fn edit(rule: Rule) -> Edit {
    Edit {
        id: None,
        branch: branch(),
        project: "shop".into(),
        name: "main".into(),
        rule,
        fix: false,
    }
}

/// One schedule made at `made`, and its name.
fn kept_with(rule: Rule, made: Timestamp) -> (Kept, ScheduleId) {
    let mut kept = Kept::default();
    let id = kept.save(edit(rule), made).unwrap();
    (kept, id)
}

fn history(kept: &Kept, id: &ScheduleId) -> Vec<(Timestamp, Happened)> {
    kept.get(id)
        .unwrap()
        .history
        .iter()
        .map(|entry| (entry.at, entry.happened.clone()))
        .collect()
}

#[test]
fn a_time_of_day_reads_as_two_digit_hours_and_minutes_only() {
    assert_eq!("09:00".parse::<At>().unwrap().to_string(), "09:00");
    assert_eq!(" 23:59 ".parse::<At>().unwrap().to_string(), "23:59");
    for wrong in ["9:00", "24:00", "12:60", "12-00", "", "ab:cd", "+1:00"] {
        assert!(wrong.parse::<At>().is_err(), "{wrong:?} is refused");
    }
}

#[test]
fn a_rule_needs_a_day() {
    assert!(Rule::new([], "09:00".parse().unwrap()).is_err());
}

#[test]
fn the_next_time_is_the_first_chosen_day_strictly_after_now() {
    let zone = seoul();
    let daily = every(&EVERY_DAY, "09:00");
    // Tuesday 2026-12-08, before and exactly at the time.
    let before = at(&zone, 2026, 12, 8, 8, 59);
    assert_eq!(
        daily.next(before, &zone),
        Some(at(&zone, 2026, 12, 8, 9, 0))
    );
    let on_time = at(&zone, 2026, 12, 8, 9, 0);
    assert_eq!(
        daily.next(on_time, &zone),
        Some(at(&zone, 2026, 12, 9, 9, 0))
    );
    // Friday after the time: weekdays skip to Monday.
    let friday = at(&zone, 2026, 12, 11, 10, 0);
    let weekdays = every(&WEEKDAYS, "09:00");
    assert_eq!(
        weekdays.next(friday, &zone),
        Some(at(&zone, 2026, 12, 14, 9, 0))
    );
    // One day a week, on that day after its time: a week on.
    let thursdays = every(&[Day::Thu], "18:30");
    let thursday = at(&zone, 2026, 12, 10, 19, 0);
    assert_eq!(
        thursdays.next(thursday, &zone),
        Some(at(&zone, 2026, 12, 17, 18, 30))
    );
}

#[test]
fn daylight_saving_moves_a_skipped_time_past_the_gap_and_runs_a_repeated_one_once() {
    let zone = new_york();
    let night = every(&EVERY_DAY, "02:30");
    // 2026-03-08: 02:00 becomes 03:00, so 02:30 falls just after the gap, at 03:30 EDT.
    let spring = night.next(at(&zone, 2026, 3, 8, 0, 0), &zone).unwrap();
    assert_eq!(spring, "2026-03-08T07:30:00Z".parse::<Timestamp>().unwrap());
    // 2026-11-01: 01:30 happens twice; the first, in EDT, is the one, and the next is a day on.
    let early = every(&EVERY_DAY, "01:30");
    let first = early.next(at(&zone, 2026, 11, 1, 0, 0), &zone).unwrap();
    assert_eq!(first, "2026-11-01T05:30:00Z".parse::<Timestamp>().unwrap());
    let then = early.next(first, &zone).unwrap();
    assert_eq!(then, "2026-11-02T06:30:00Z".parse::<Timestamp>().unwrap());
}

#[test]
fn a_rule_reads_in_words() {
    assert_eq!(every(&EVERY_DAY, "09:00").describe(), "Every day at 09:00");
    assert_eq!(every(&WEEKDAYS, "07:15").describe(), "Weekdays at 07:15");
    assert_eq!(
        every(&[Day::Sun, Day::Sat], "10:00").describe(),
        "Weekends at 10:00"
    );
    assert_eq!(
        every(&[Day::Thu, Day::Mon], "18:30").describe(),
        "Mon, Thu at 18:30"
    );
}

#[test]
fn a_time_reads_beside_today() {
    let zone = seoul();
    // Tuesday 2026-12-08, noon.
    let now = at(&zone, 2026, 12, 8, 12, 0);
    let said = |y, m, d, h| when(at(&zone, y, m, d, h, 0), now, &zone);
    assert_eq!(said(2026, 12, 8, 9), "Today 09:00");
    assert_eq!(said(2026, 12, 9, 9), "Tomorrow 09:00");
    assert_eq!(said(2026, 12, 7, 9), "Yesterday 09:00");
    assert_eq!(said(2026, 12, 11, 9), "Fri 09:00");
    assert_eq!(
        said(2026, 12, 4, 9),
        "Dec 4 09:00",
        "a past day goes by its date"
    );
    assert_eq!(said(2026, 12, 20, 9), "Dec 20 09:00");
    assert_eq!(said(2027, 1, 20, 9), "Jan 20, 2027 09:00");
}

#[test]
fn times_that_passed_while_the_app_was_closed_are_missed_and_none_runs() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 6, 20, 0));
    // The app starts again on the 8th at 09:01, a minute after a time.
    let started = at(&zone, 2026, 12, 8, 9, 1);
    assert_eq!(kept.tick(started, &zone, true), Vec::<Due>::new());
    assert_eq!(
        history(&kept, &id),
        [
            (at(&zone, 2026, 12, 8, 9, 0), Happened::Missed),
            (at(&zone, 2026, 12, 7, 9, 0), Happened::Missed),
        ]
    );
    // A later look finds nothing more to do.
    assert!(
        kept.tick(at(&zone, 2026, 12, 8, 9, 2), &zone, false)
            .is_empty()
    );
    assert_eq!(history(&kept, &id).len(), 2);
}

#[test]
fn while_the_app_runs_a_time_found_on_time_runs_once() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 8, 8, 0));
    assert!(
        kept.tick(at(&zone, 2026, 12, 8, 8, 59), &zone, false)
            .is_empty()
    );
    let found = at(&zone, 2026, 12, 8, 9, 0) + jiff::SignedDuration::from_secs(20);
    assert_eq!(
        kept.tick(found, &zone, false),
        [Due {
            schedule: id.clone(),
            at: at(&zone, 2026, 12, 8, 9, 0)
        }]
    );
    assert!(
        kept.tick(found + jiff::SignedDuration::from_secs(30), &zone, false)
            .is_empty()
    );
    assert!(
        history(&kept, &id).is_empty(),
        "the Run notes itself once started"
    );
}

#[test]
fn a_time_found_after_the_machine_slept_is_missed_and_only_a_recent_one_runs() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 6, 8, 0));
    // Asleep from the 6th until past the grace after the 8th's time.
    let late = at(&zone, 2026, 12, 8, 9, 0) + GRACE + jiff::SignedDuration::from_secs(1);
    assert!(kept.tick(late, &zone, false).is_empty());
    assert_eq!(history(&kept, &id).len(), 3);
    assert!(
        history(&kept, &id)
            .iter()
            .all(|(_, happened)| *happened == Happened::Missed)
    );
    // Asleep from the 9th's morning until within the grace after the 10th's time: that one runs.
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 9, 8, 0));
    let soon = at(&zone, 2026, 12, 10, 9, 0) + GRACE;
    assert_eq!(
        kept.tick(soon, &zone, false),
        [Due {
            schedule: id.clone(),
            at: at(&zone, 2026, 12, 10, 9, 0)
        }]
    );
    assert_eq!(
        history(&kept, &id),
        [(at(&zone, 2026, 12, 9, 9, 0), Happened::Missed)]
    );
}

#[test]
fn a_schedule_that_is_off_misses_nothing_and_runs_nothing() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 6, 8, 0));
    kept.turn(&id, false, at(&zone, 2026, 12, 6, 8, 1)).unwrap();
    assert!(
        kept.tick(at(&zone, 2026, 12, 8, 9, 0), &zone, false)
            .is_empty()
    );
    assert_eq!(kept.next(at(&zone, 2026, 12, 8, 9, 0), &zone), None);
    // Turned on again later, it counts from then: nothing of the days it was off is missed.
    kept.turn(&id, true, at(&zone, 2026, 12, 10, 12, 0))
        .unwrap();
    assert!(
        kept.tick(at(&zone, 2026, 12, 10, 12, 0), &zone, true)
            .is_empty()
    );
    assert!(history(&kept, &id).is_empty());
    assert_eq!(
        kept.next(at(&zone, 2026, 12, 10, 12, 0), &zone),
        Some(at(&zone, 2026, 12, 11, 9, 0))
    );
}

#[test]
fn a_history_keeps_only_its_newest_entries() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 1, 1, 8, 0));
    // Closed for a year.
    kept.tick(at(&zone, 2026, 12, 31, 10, 0), &zone, true);
    let kept_history = history(&kept, &id);
    assert_eq!(kept_history.len(), HISTORY);
    assert_eq!(kept_history[0].0, at(&zone, 2026, 12, 31, 9, 0));
    let oldest = 31 - i8::try_from(HISTORY).unwrap() + 1;
    assert_eq!(
        kept_history[HISTORY - 1].0,
        at(&zone, 2026, 12, oldest, 9, 0)
    );
}

#[test]
fn a_run_settles_in_place_with_what_its_fix_came_to() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 8, 8, 0));
    let run: artifactize_core::types::RunId = "run-1".parse().unwrap();
    let time = at(&zone, 2026, 12, 8, 9, 0);
    kept.record(
        &id,
        Entry {
            at: time,
            happened: Happened::Run {
                run: run.clone(),
                by_hand: false,
                ended: None,
                fix: None,
            },
        },
    );
    assert_eq!(kept.unsettled(), [(id.clone(), run.clone())]);
    kept.settle(&id, &run, Ended::Red, None);
    let reason = Fix::Unasked {
        reason: "not trusted".into(),
    };
    kept.settle(&id, &run, Ended::Red, Some(reason.clone()));
    assert!(kept.unsettled().is_empty());
    assert_eq!(
        history(&kept, &id),
        [(
            time,
            Happened::Run {
                run,
                by_hand: false,
                ended: Some(Ended::Red),
                fix: Some(reason)
            }
        )]
    );
}

#[test]
fn an_edit_counts_its_times_from_when_it_was_saved_and_keeps_its_history() {
    let zone = seoul();
    let (mut kept, id) = kept_with(every(&EVERY_DAY, "09:00"), at(&zone, 2026, 12, 6, 8, 0));
    kept.tick(at(&zone, 2026, 12, 7, 12, 0), &zone, true);
    let mut changed = edit(every(&WEEKDAYS, "07:00"));
    changed.id = Some(id.clone());
    changed.fix = true;
    assert_eq!(
        kept.save(changed, at(&zone, 2026, 12, 8, 12, 0)).unwrap(),
        id
    );
    let schedule = kept.get(&id).unwrap();
    assert!(schedule.fix);
    assert_eq!(schedule.rule.describe(), "Weekdays at 07:00");
    assert_eq!(
        schedule.history.len(),
        2,
        "the 6th's and 7th's missed times stay"
    );
    assert_eq!(
        kept.next(at(&zone, 2026, 12, 8, 12, 0), &zone),
        Some(at(&zone, 2026, 12, 9, 7, 0))
    );
    assert!(kept.remove(&id).is_ok());
    assert!(kept.remove(&id).is_err());
}

#[test]
fn the_store_keeps_the_schedules_whole_and_leaves_a_file_it_cannot_read_alone() {
    let zone = seoul();
    let state = tempfile::tempdir().unwrap();
    let store = Store::of(state.path());
    assert_eq!(
        store.read().unwrap(),
        Kept::default(),
        "none before the first"
    );
    let (kept, _) = kept_with(every(&WEEKDAYS, "09:00"), at(&zone, 2026, 12, 8, 8, 0));
    store.write(&kept).unwrap();
    assert_eq!(store.read().unwrap(), kept);
    let file = state.path().join("desktop").join("schedules.json");
    std::fs::write(&file, r#"{"version": 2, "schedules": []}"#).unwrap();
    assert!(store.read().is_err(), "another version is not read");
    // Schedules whose file cannot be read are not changed, so the file stays as it was.
    let schedules = Schedules::new(
        state.path(),
        Arc::new(Fixed::at(at(&zone, 2026, 12, 8, 9, 0))),
    );
    assert!(schedules.turn(&"1".parse().unwrap(), false).is_err());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"version": 2, "schedules": []}"#
    );
}

/// A clock that says what a test sets.
struct Fixed(Mutex<Timestamp>);

impl Fixed {
    fn at(now: Timestamp) -> Self {
        Self(Mutex::new(now))
    }
}

impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
    fn zone(&self) -> TimeZone {
        seoul()
    }
}

#[tokio::test]
async fn the_view_names_the_next_time_and_the_history_beside_now() {
    let zone = seoul();
    let state = tempfile::tempdir().unwrap();
    let clock = Arc::new(Fixed::at(at(&zone, 2026, 12, 8, 8, 0)));
    let schedules = Schedules::new(state.path(), clock.clone());
    schedules
        .save(
            super::ScheduleEdit {
                id: None,
                branch: branch(),
                days: EVERY_DAY.to_vec(),
                at: "09:00".into(),
                fix: true,
            },
            "shop".into(),
            "main".into(),
        )
        .unwrap();
    assert!(
        schedules
            .save(
                super::ScheduleEdit {
                    id: None,
                    branch: branch(),
                    days: Vec::new(),
                    at: "09:00".into(),
                    fix: false,
                },
                "shop".into(),
                "main".into(),
            )
            .is_err(),
        "a schedule without a day is refused"
    );
    // A day later the app starts again at 10:00: the 8th's and the 9th's times were missed.
    *clock.0.lock().unwrap() = at(&zone, 2026, 12, 9, 10, 0);
    assert!(schedules.tick(true).is_empty());
    let view = schedules.view(state.path()).await;
    let [schedule] = view.schedules.as_slice() else {
        panic!("one schedule: {view:?}");
    };
    assert_eq!(schedule.rule, "Every day at 09:00");
    assert_eq!(schedule.next.as_deref(), Some("Tomorrow 09:00"));
    let said: Vec<_> = schedule
        .history
        .iter()
        .map(|entry| {
            (
                entry.at.as_str(),
                matches!(entry.happened, super::ScheduleHappened::Missed),
            )
        })
        .collect();
    assert_eq!(said, [("Today 09:00", true), ("Yesterday 09:00", true)]);
    // Kept for the next app.
    let again = Schedules::new(state.path(), clock);
    assert_eq!(again.view(state.path()).await.schedules.len(), 1);
}
