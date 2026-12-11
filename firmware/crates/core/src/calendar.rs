//! The calendar the clock chip keeps: dates from 2000 to 2099, as seconds
//! since 2000-01-01 00:00:00 and back.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl DateTime {
    /// Stock's boot check: a month and a day that exist in no calendar, or
    /// an hour, minute or second out of range, mean the chip lost its time.
    pub fn valid(&self) -> bool {
        (1..=12).contains(&self.month)
            && (1..=31).contains(&self.day)
            && self.hour <= 23
            && self.minute <= 59
            && self.second <= 59
            && (2000..2100).contains(&self.year)
    }

    /// Seconds since 2000-01-01 00:00:00.
    pub fn seconds(&self) -> u32 {
        let days = days_before(self.year, self.month) + u32::from(self.day) - 1;
        ((days * 24 + u32::from(self.hour)) * 60 + u32::from(self.minute)) * 60
            + u32::from(self.second)
    }

    /// The time `seconds` after 2000-01-01 00:00:00.
    pub fn from_seconds(seconds: u32) -> Self {
        let mut days = seconds / 86_400;
        let rest = seconds % 86_400;
        let mut year = 2000;
        while days >= year_days(year) {
            days -= year_days(year);
            year += 1;
        }
        let mut month = 1;
        while days >= u32::from(month_days(year, month)) {
            days -= u32::from(month_days(year, month));
            month += 1;
        }
        DateTime {
            year,
            month,
            day: days as u8 + 1,
            hour: (rest / 3600) as u8,
            minute: (rest / 60 % 60) as u8,
            second: (rest % 60) as u8,
        }
    }
}

const fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

const fn year_days(year: u16) -> u32 {
    if leap(year) { 366 } else { 365 }
}

/// Days in `month` of `year`.
pub const fn month_days(year: u16, month: u8) -> u8 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_before(year: u16, month: u8) -> u32 {
    let years: u32 = (2000..year).map(year_days).sum();
    let months: u32 = (1..month).map(|m| u32::from(month_days(year, m))).sum();
    years + months
}

/// 0 for Sunday to 6 for Saturday. 2000-01-01 was a Saturday.
pub fn weekday(year: u16, month: u8, day: u8) -> u8 {
    ((days_before(year, month) + u32::from(day) - 1 + 6) % 7) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_round_trip() {
        for t in [
            DateTime {
                year: 2026,
                month: 6,
                day: 26,
                hour: 12,
                minute: 0,
                second: 0,
            },
            DateTime {
                year: 2000,
                month: 1,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0,
            },
            DateTime {
                year: 2028,
                month: 2,
                day: 29,
                hour: 23,
                minute: 59,
                second: 59,
            },
            DateTime {
                year: 2099,
                month: 12,
                day: 31,
                hour: 1,
                minute: 2,
                second: 3,
            },
        ] {
            assert_eq!(DateTime::from_seconds(t.seconds()), t);
        }
        assert_eq!(weekday(2026, 12, 4), 5);
    }
}
