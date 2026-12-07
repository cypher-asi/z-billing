//! UTC scheduling rules for Wilder autobuy. All clock inputs come from the caller.

use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Months, NaiveTime, TimeDelta, Utc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Frequency {
    Daily,
    Weekly,
    Monthly,
}

/// Use today's delayed reset if strictly future; otherwise advance that candidate once.
/// Returns `None` if the delay or the resulting timestamp is out of range.
pub(crate) fn first_run(
    now: DateTime<Utc>,
    reset_utc: NaiveTime,
    delay: Duration,
    frequency: Frequency,
) -> Option<DateTime<Utc>> {
    let reset = now.date_naive().and_time(reset_utc).and_utc();
    let candidate = reset.checked_add_signed(TimeDelta::from_std(delay).ok()?)?;
    if candidate > now {
        Some(candidate)
    } else {
        advance(candidate, frequency)
    }
}

/// Advance from the scheduled instant, returning `None` on timestamp overflow.
pub(crate) fn advance(candidate: DateTime<Utc>, frequency: Frequency) -> Option<DateTime<Utc>> {
    match frequency {
        Frequency::Daily => candidate.checked_add_days(Days::new(1)),
        Frequency::Weekly => candidate.checked_add_days(Days::new(7)),
        Frequency::Monthly => {
            // JS setUTCMonth preserves the day number even if the target month is shorter.
            // Start at the first of next month and let the zero-based day overflow.
            candidate
                .with_day(1)?
                .checked_add_months(Months::new(1))?
                .checked_add_days(Days::new(u64::from(candidate.day0())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(timestamp: &str) -> DateTime<Utc> {
        timestamp.parse().unwrap()
    }

    #[test]
    fn delay_counts_even_after_reset_and_can_cross_midnight() {
        let now = utc("2025-01-31T23:59:59Z");
        let reset = NaiveTime::from_hms_opt(23, 55, 0).unwrap();
        assert_eq!(
            first_run(now, reset, Duration::from_secs(600), Frequency::Monthly),
            Some(utc("2025-02-01T00:05:00Z"))
        );
    }

    #[test]
    fn equal_or_past_candidates_advance_from_the_delayed_reset() {
        let candidate = utc("2025-12-31T12:05:00Z");
        let reset = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let delay = Duration::from_secs(300);
        assert_eq!(
            first_run(candidate, reset, delay, Frequency::Daily),
            Some(utc("2026-01-01T12:05:00Z"))
        );
        assert_eq!(
            first_run(utc("2025-12-31T18:00:00Z"), reset, delay, Frequency::Weekly),
            Some(utc("2026-01-07T12:05:00Z"))
        );
    }

    #[test]
    fn monthly_overflow_depends_on_length_of_target_month() {
        for (start, expected) in [
            ("2024-01-31T08:30:45.123Z", "2024-03-02T08:30:45.123Z"),
            ("2025-01-31T08:30:45.123Z", "2025-03-03T08:30:45.123Z"),
            ("2025-12-31T08:30:45.123Z", "2026-01-31T08:30:45.123Z"),
        ] {
            let start = utc(start);
            assert_eq!(
                first_run(start, start.time(), Duration::ZERO, Frequency::Monthly),
                Some(utc(expected))
            );
        }
    }

    #[test]
    fn unrepresentable_candidates_return_none() {
        let last = DateTime::<Utc>::MAX_UTC;
        for frequency in [Frequency::Daily, Frequency::Weekly, Frequency::Monthly] {
            assert_eq!(advance(last, frequency), None);
        }
        for delay in [Duration::from_secs(1), Duration::MAX] {
            assert_eq!(first_run(last, last.time(), delay, Frequency::Daily), None);
        }
    }
}
