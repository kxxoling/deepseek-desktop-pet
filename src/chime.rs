//! 整点报时：每到整点，宠物说一句现在几点并朗读出来。默认关闭。
//! 报时跟随「提醒」的统一检查：两次检查之间跨过一个整点就报一次，程序休眠醒来不会把错过的整点挨个补报。

use jiff::ZonedDateTime;

/// 报时气泡停留的秒数
pub const CHIME_SECS: f64 = 5.0;

/// 报时开关在 config 里的键
pub const ENABLED_KEY: &str = "hourly_chime";

/// 报时的那句话；`hour` 是 24 小时制的钟点
pub fn line(hour: i8) -> String {
    format!("现在是 {hour} 点整")
}

/// 报时气泡里该写几点：`now` 所在的这个整点
pub fn hour_of(now: &ZonedDateTime) -> i8 {
    now.hour()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    fn at(h: i8, min: i8, sec: i8) -> ZonedDateTime {
        DateTime::constant(2026, 12, 25, h, min, sec, 0)
            .to_zoned_datetime(TimeZone::fixed(jiff::tz::Offset::constant(8)))
            .unwrap()
    }

    #[test]
    fn line_states_the_hour_in_24_hour_form() {
        assert_eq!(line(0), "现在是 0 点整");
        assert_eq!(line(9), "现在是 9 点整");
        assert_eq!(line(23), "现在是 23 点整");
    }

    #[test]
    fn hour_is_taken_from_the_clock() {
        assert_eq!(hour_of(&at(9, 0, 0)), 9);
        assert_eq!(hour_of(&at(23, 0, 40)), 23);
        assert_eq!(hour_of(&at(0, 0, 1)), 0);
    }
}
