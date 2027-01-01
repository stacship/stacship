//! Which times `croner` gives for schedules in a time zone, above all when the clocks change.

use croner::Cron;
use croner::parser::{CronParser, Seconds, Year};
use laravel::time::{Timestamp, ToSpan, ZonedDateTime};

fn parse(cron: &str) -> Option<Cron> {
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build()
        .parse(cron)
        .ok()
}

/// The next times after `after`, in UTC. Each is found from the one before, as StacShip does.
fn next(cron: &str, zone: &str, after: &str, count: usize) -> Vec<String> {
    let cron = parse(cron).unwrap();
    let mut now: ZonedDateTime = after.parse::<Timestamp>().unwrap().in_tz(zone).unwrap();

    (0..count)
        .map(|_| {
            now = cron.find_next_occurrence(&now, false).unwrap();
            now.timestamp().to_string()
        })
        .collect()
}

#[test]
fn a_time_that_does_not_exist_runs_right_after_the_gap() {
    // Berlin skips from 02:00 to 03:00 on 28 March 2027, and New York on 14 March...
    assert_eq!(
        next("30 2 * * *", "Europe/Berlin", "2027-03-27T00:00:00Z", 3),
        ["2027-03-27T01:30:00Z", "2027-03-28T01:00:00Z", "2027-03-29T00:30:00Z"]
    );
    assert_eq!(
        next("30 2 * * *", "America/New_York", "2027-03-13T12:00:00Z", 2),
        ["2027-03-14T07:00:00Z", "2027-03-15T06:30:00Z"]
    );
}

#[test]
fn a_time_that_comes_twice_runs_once() {
    // Berlin repeats 02:00 to 03:00 on 31 October 2027, and New York 01:00 to 02:00 on 7 November...
    assert_eq!(
        next("30 2 * * *", "Europe/Berlin", "2027-10-30T12:00:00Z", 2),
        ["2027-10-31T00:30:00Z", "2027-11-01T01:30:00Z"]
    );
    assert_eq!(
        next("30 1 * * *", "America/New_York", "2027-11-06T12:00:00Z", 2),
        ["2027-11-07T05:30:00Z", "2027-11-08T06:30:00Z"]
    );
}

#[test]
fn an_interval_keeps_its_pace() {
    let every_half_hour = |after| next("*/30 * * * *", "Europe/Berlin", after, 6);
    for after in ["2027-03-28T00:00:00Z", "2027-10-31T00:00:00Z"] {
        let start: Timestamp = after.parse().unwrap();
        let expected: Vec<_> = (1..=6)
            .map(|half| (start + (half * 30).minutes()).to_string())
            .collect();
        assert_eq!(every_half_hour(after), expected);
    }
}

#[test]
fn local_hours_stay_the_same_all_year() {
    assert_eq!(
        next("0 8 * * 1-5", "Europe/Berlin", "2027-03-26T08:00:00Z", 2),
        ["2027-03-29T06:00:00Z", "2027-03-30T06:00:00Z"]
    );
    assert_eq!(
        next("0 0 29 2 *", "UTC", "2027-01-01T00:00:00Z", 2),
        ["2028-02-29T00:00:00Z", "2032-02-29T00:00:00Z"]
    );
}

#[test]
fn only_five_fields_that_can_happen() {
    for wrong in [
        "",
        "* * * *",
        "* * * * * *",
        "61 * * * *",
        "0 25 * * *",
        "every day",
        "0 0 * * 9",
    ] {
        assert!(parse(wrong).is_none(), "{wrong}");
    }
    let never = parse("0 0 31 2 *").unwrap();
    let start = std::time::Instant::now();
    let now = Timestamp::now().in_tz("UTC").unwrap();
    assert!(never.find_next_occurrence(&now, false).is_err());
    println!("gave up after {:?}", start.elapsed());
}
