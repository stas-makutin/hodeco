//! Duration units shared by configuration, parameter, and task editors.

use hodeco_contract::utils::HumanDuration;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeUnit {
    Nanoseconds,
    Microseconds,
    Milliseconds,
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
}

impl TimeUnit {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 8] = [
        Self::Nanoseconds,
        Self::Microseconds,
        Self::Milliseconds,
        Self::Seconds,
        Self::Minutes,
        Self::Hours,
        Self::Days,
        Self::Weeks,
    ];

    /// Units used by service and protocol parameters.
    pub(crate) const PARAMETERS: [Self; 6] = [
        Self::Nanoseconds,
        Self::Microseconds,
        Self::Milliseconds,
        Self::Seconds,
        Self::Minutes,
        Self::Hours,
    ];

    const WHOLE_SECONDS: [Self; 5] = [
        Self::Seconds,
        Self::Minutes,
        Self::Hours,
        Self::Days,
        Self::Weeks,
    ];

    const EDITOR_MILLIS: [Self; 6] = [
        Self::Milliseconds,
        Self::Seconds,
        Self::Minutes,
        Self::Hours,
        Self::Days,
        Self::Weeks,
    ];

    pub(crate) fn editor_units(allow_millis: bool) -> &'static [Self] {
        if allow_millis {
            &Self::EDITOR_MILLIS
        } else {
            &Self::WHOLE_SECONDS
        }
    }

    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            Self::Nanoseconds => "ns",
            Self::Microseconds => "us",
            Self::Milliseconds => "ms",
            Self::Seconds => "s",
            Self::Minutes => "m",
            Self::Hours => "h",
            Self::Days => "d",
            Self::Weeks => "w",
        }
    }

    pub(crate) const fn nanos(self) -> u128 {
        match self {
            Self::Nanoseconds => 1,
            Self::Microseconds => 1_000,
            Self::Milliseconds => 1_000_000,
            Self::Seconds => 1_000_000_000,
            Self::Minutes => 60_000_000_000,
            Self::Hours => 3_600_000_000_000,
            Self::Days => 86_400_000_000_000,
            Self::Weeks => 604_800_000_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimeParts {
    pub(crate) amount: u64,
    pub(crate) unit: TimeUnit,
}

/// Parses an explicit number/unit pair or a contract duration string.
pub(crate) fn parse_parts(value: &str, units: &[TimeUnit]) -> Option<TimeParts> {
    let value = value.trim();
    for unit in units.iter().rev() {
        if let Some(amount) = value.strip_suffix(unit.suffix())
            && let Ok(amount) = amount.trim().parse::<u64>()
        {
            return Some(TimeParts {
                amount,
                unit: *unit,
            });
        }
    }
    let nanos = value.parse::<HumanDuration>().ok()?.as_std().as_nanos();
    if nanos == 0 {
        return Some(TimeParts {
            amount: 0,
            unit: TimeUnit::Seconds,
        });
    }
    for unit in units.iter().rev() {
        if nanos.is_multiple_of(unit.nanos()) {
            return Some(TimeParts {
                amount: u64::try_from(nanos / unit.nanos()).ok()?,
                unit: *unit,
            });
        }
    }
    None
}

/// Splits a `Duration` into the largest allowed unit, with a nanosecond
/// fallback for values that are not a whole number of any larger unit.
pub(crate) fn parts_from_duration(duration: Duration, units: &[TimeUnit]) -> TimeParts {
    let nanos = duration.as_nanos();
    if nanos == 0 {
        return TimeParts {
            amount: 0,
            unit: TimeUnit::Seconds,
        };
    }
    for unit in units.iter().rev() {
        if nanos.is_multiple_of(unit.nanos()) {
            return TimeParts {
                amount: (nanos / unit.nanos()) as u64,
                unit: *unit,
            };
        }
    }
    TimeParts {
        amount: nanos.max(1) as u64,
        unit: TimeUnit::Nanoseconds,
    }
}

pub(crate) fn format_parts(parts: TimeParts) -> String {
    format!("{} {}", parts.amount, parts.unit.suffix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_suffixes_and_contract_durations() {
        assert_eq!(
            parse_parts("150 ms", &TimeUnit::ALL).map(|parts| (parts.amount, parts.unit)),
            Some((150, TimeUnit::Milliseconds))
        );
        assert_eq!(
            parse_parts("2h", &TimeUnit::ALL).map(|parts| (parts.amount, parts.unit)),
            Some((2, TimeUnit::Hours))
        );
        assert_eq!(
            parse_parts("1 MiB", &TimeUnit::ALL),
            None,
            "a size is not a duration"
        );
        assert_eq!(
            parse_parts(
                &HumanDuration::from_std(Duration::from_secs(90)).to_string(),
                &TimeUnit::ALL
            )
            .map(|parts| (parts.amount, parts.unit)),
            Some((90, TimeUnit::Seconds))
        );
    }

    #[test]
    fn splits_durations_into_the_largest_allowed_unit() {
        let parts = parts_from_duration(Duration::from_secs(3_600), &TimeUnit::PARAMETERS);
        assert_eq!((parts.amount, parts.unit), (1, TimeUnit::Hours));
        let parts = parts_from_duration(Duration::from_nanos(1_500), &TimeUnit::PARAMETERS);
        assert_eq!((parts.amount, parts.unit), (1_500, TimeUnit::Nanoseconds));
    }
}
