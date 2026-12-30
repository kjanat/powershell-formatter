use pwsh_runtime::DateTime;
use pwsh_runtime::DateTimeKind;
use pwsh_runtime::TimeZone;
use pwsh_runtime::ZoneOffset;

const MINUTE: i64 = 600_000_000;
const T: i64 = 638662104000000000;

#[test]
fn repeated_times_do_not_require_a_daylight_flag_change() {
    for daylight in [false, true] {
        let before = ZoneOffset::new(60, daylight).unwrap();
        let after = ZoneOffset::new(0, daylight).unwrap();
        let zone = TimeZone::new(before, vec![(T, after)]).unwrap();
        for minute in [0, 10, 59] {
            let instant = T + minute * MINUTE;
            let first = zone.local_date(instant - 60 * MINUTE).unwrap();
            let second = zone.local_date(instant).unwrap();
            assert_eq!(first.ticks(), second.ticks());
            assert_eq!(zone.at_local(first), before);
            assert_eq!(zone.at_local(second), after);
            assert_eq!(zone.to_utc(first).ticks(), instant - 60 * MINUTE);
            assert_eq!(zone.to_utc(second).ticks(), instant);
            assert_eq!(
                TimeZone::fixed(30).unwrap().to_utc(second).ticks(),
                instant - 30 * MINUTE
            );
            let moved = second.with_ticks(T - 120 * MINUTE).unwrap();
            assert_eq!(zone.at_local(moved), before);
        }
    }
}

#[test]
fn overlapping_clock_changes_can_have_more_than_two_occurrences() {
    let plus = |minutes| ZoneOffset::new(minutes, false).unwrap();
    let zone = TimeZone::new(plus(120), vec![(T, plus(60)), (T + 30 * MINUTE, plus(0))]).unwrap();
    for minute in [-50, 10, 70] {
        let instant = DateTime::new(T + minute * MINUTE, DateTimeKind::Utc).unwrap();
        let local = zone.to_local(instant);
        assert_eq!(local.ticks(), T + 70 * MINUTE);
        assert_eq!(zone.to_utc(local), instant);
    }
}
