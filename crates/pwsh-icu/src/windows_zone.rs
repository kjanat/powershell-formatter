//! Read the current Windows zone and its historical rules once. Windows
//! exports positive biases west of UTC. The consumer performs date arithmetic
//! in its own calendar, which includes years before the FILETIME epoch.
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION;
use windows_sys::Win32::System::Time::GetDynamicTimeZoneInformation;
use windows_sys::Win32::System::Time::GetDynamicTimeZoneInformationEffectiveYears;
use windows_sys::Win32::System::Time::GetTimeZoneInformationForYear;
use windows_sys::Win32::System::Time::TIME_ZONE_ID_INVALID;
use windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION;

pub struct LocalZone {
    pub first_year: u16,
    pub rules: Vec<TIME_ZONE_INFORMATION>,
    pub bias: i32,
}

pub fn local() -> Option<LocalZone> {
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: This is a writable, correctly sized Windows SDK structure.
    if unsafe { GetDynamicTimeZoneInformation(&mut zone) } == TIME_ZONE_ID_INVALID {
        return None;
    }
    let mut first = 0;
    let mut last = 0;
    let transitions = daylight_transitions(&zone);
    if transitions.is_some()
        // SAFETY: The zone was initialized above. Both output years are
        // distinct, live, writable DWORDs.
        && unsafe { GetDynamicTimeZoneInformationEffectiveYears(&zone, &mut first, &mut last) } == 0
        && (1..=9999).contains(&first)
        && (first..=9999).contains(&last)
    {
        let rules = (first..=last)
            .map(|year| {
                let mut rule = TIME_ZONE_INFORMATION::default();
                // SAFETY: The year is in the advertised range and the
                // output does not alias the initialized zone descriptor.
                let ok = unsafe { GetTimeZoneInformationForYear(year as u16, &zone, &mut rule) };
                (ok != 0).then_some(rule)
            })
            .collect::<Option<Vec<_>>>()?;
        return Some(LocalZone {
            first_year: first as u16,
            rules,
            bias: zone.Bias,
        });
    }
    // Zones without a Dynamic DST registry entry repeat their standard
    // rule. Disabling automatic clock changes suppresses both transitions.
    let (standard, daylight) = transitions.unwrap_or_default();
    Some(LocalZone {
        first_year: 1,
        bias: zone.Bias,
        rules: vec![TIME_ZONE_INFORMATION {
            Bias: zone.Bias,
            StandardBias: zone.StandardBias,
            StandardDate: standard,
            DaylightBias: zone.DaylightBias,
            DaylightDate: daylight,
            ..TIME_ZONE_INFORMATION::default()
        }],
    })
}

// Windows BOOLEAN is a byte. Every nonzero value disables clock changes.
fn daylight_transitions(zone: &DYNAMIC_TIME_ZONE_INFORMATION) -> Option<(SYSTEMTIME, SYSTEMTIME)> {
    (zone.DynamicDaylightTimeDisabled == 0).then_some((zone.StandardDate, zone.DaylightDate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_zero_allows_daylight_transitions() {
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        zone.StandardDate.wMonth = 11;
        zone.DaylightDate.wMonth = 3;
        let (standard, daylight) = daylight_transitions(&zone).unwrap();
        assert_eq!((standard.wMonth, daylight.wMonth), (11, 3));

        for disabled in [1, u8::MAX] {
            zone.DynamicDaylightTimeDisabled = disabled;
            assert!(daylight_transitions(&zone).is_none());
        }
    }
}
