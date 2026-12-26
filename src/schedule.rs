//! 定时触发：给待办、整点报时、节日提醒这类「到某个时刻做一件事」的功能算下次触发的时刻。
//! 只在「上次检查之后、这次检查之时」到期的才触发，所以每个时刻至多触发一次；程序没在运行时错过的到期不补发。
//! 时刻都带时区，程序里用本地时区，报时与节日按用户看到的时间算。

// 接入定时功能的各项功能陆续加入，在此之前这里的接口还没有调用方
#![allow(dead_code)]

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{ToSpan, ZonedDateTime};

/// 一天里有几个小时、一小时里有几分钟
const HOURS_PER_DAY: i32 = 24;
const MINUTES_PER_HOUR: i32 = 60;
/// 找「每年某一天」的下一个日期时最多往后看的年数，足够跨过不是闰年的世纪年
const YEARS_TO_SCAN: i16 = 8;

/// 触发规则
#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    /// 只触发一次
    Once(ZonedDateTime),
    /// 每个整点
    Hourly,
    /// 每天的固定时刻
    Daily { hour: i32, minute: i32 },
    /// 每年固定日期的固定时刻
    Yearly {
        month: i32,
        day: i32,
        hour: i32,
        minute: i32,
    },
}

/// `date` 所在这一天在 `tz` 时区的指定时刻；时分超出范围（比如 2 月 30 日、25 点）时返回 `None`。
/// 夏令时让这一刻不存在或出现两次时，由时区库按通常习惯折算到实际存在的一刻
fn at_time(tz: &TimeZone, date: Date, hour: i32, minute: i32) -> Option<ZonedDateTime> {
    if !(0..HOURS_PER_DAY).contains(&hour) || !(0..MINUTES_PER_HOUR).contains(&minute) {
        return None;
    }
    let (hour, minute) = (i8::try_from(hour).ok()?, i8::try_from(minute).ok()?);
    let naive = DateTime::new(date.year(), date.month(), date.day(), hour, minute, 0, 0).ok()?;
    naive.to_zoned_datetime(tz.clone()).ok()
}

/// `now` 之后（不含 `now`）的第一个指定时刻
pub fn next_daily_after(
    tz: &TimeZone,
    now: &ZonedDateTime,
    hour: i32,
    minute: i32,
) -> Option<ZonedDateTime> {
    let today = at_time(tz, now.date(), hour, minute)?;
    if today > *now {
        return Some(today);
    }
    let tomorrow = now.date().tomorrow().ok()?;
    at_time(tz, tomorrow, hour, minute)
}

/// `now` 之后（不含 `now`）的第一个整点
pub fn next_hourly_after(tz: &TimeZone, now: &ZonedDateTime) -> Option<ZonedDateTime> {
    // 把分、秒、亚秒清零得到本小时的整点，再加一小时
    let floor = now
        .datetime()
        .with()
        .minute(0)
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .ok()?;
    let next = floor.checked_add(1.hour()).ok()?;
    next.to_zoned_datetime(tz.clone()).ok()
}

/// `now` 之后（不含 `now`）的第一个该日期的指定时刻；2 月 29 日的规则只在闰年触发
pub fn next_yearly_after(
    tz: &TimeZone,
    now: &ZonedDateTime,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
) -> Option<ZonedDateTime> {
    let (month, day) = (i8::try_from(month).ok()?, i8::try_from(day).ok()?);
    (0..=YEARS_TO_SCAN).find_map(|years| {
        let date = Date::new(now.year() + years, month, day).ok()?;
        let at = at_time(tz, date, hour, minute)?;
        (at > *now).then_some(at)
    })
}

impl Rule {
    /// `now` 之后（不含 `now`）的下一个触发时刻；只触发一次且时刻已过的规则没有下一个
    pub fn next_after(&self, tz: &TimeZone, now: &ZonedDateTime) -> Option<ZonedDateTime> {
        match self {
            Rule::Once(at) => (*at > *now).then_some(at.clone()),
            Rule::Hourly => next_hourly_after(tz, now),
            Rule::Daily { hour, minute } => next_daily_after(tz, now, *hour, *minute),
            Rule::Yearly {
                month,
                day,
                hour,
                minute,
            } => next_yearly_after(tz, now, *month, *day, *hour, *minute),
        }
    }
}

/// 到期时刻落在上次检查之后、这次检查之时（含）的区间里才算到期；从没检查过（`None`）不算，启动后的第一个周期不会把早已过去的时刻当成刚到期
pub fn crossed(
    last_tick: Option<&ZonedDateTime>,
    due: &ZonedDateTime,
    now: &ZonedDateTime,
) -> bool {
    last_tick.is_some_and(|last| last < due && due <= now)
}

/// 按一条规则计时：记着下一个到期时刻，到期后由使用方决定是否接着排下一轮
#[derive(Clone, Debug, PartialEq)]
pub struct Timer {
    tz: TimeZone,
    rule: Rule,
    next_due: Option<ZonedDateTime>,
}

impl Timer {
    /// 新建的计时器从 `now` 起算，`now` 之前到期的时刻不触发
    pub fn new(tz: TimeZone, rule: Rule, now: &ZonedDateTime) -> Self {
        let next_due = rule.next_after(&tz, now);
        Self { tz, rule, next_due }
    }

    pub fn rule(&self) -> &Rule {
        &self.rule
    }

    pub fn next_due(&self) -> Option<ZonedDateTime> {
        self.next_due.clone()
    }

    /// 这个周期内是否到期
    pub fn due(&self, last_tick: Option<&ZonedDateTime>, now: &ZonedDateTime) -> bool {
        self.next_due
            .as_ref()
            .is_some_and(|d| crossed(last_tick, d, now))
    }

    /// 到期处理后接着排下一轮；不再有下一个时刻时返回 `false`，计时器可以丢弃
    pub fn reschedule(&mut self, now: &ZonedDateTime) -> bool {
        self.next_due = self.rule.next_after(&self.tz, now);
        self.next_due.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::Offset;

    /// 测试用的固定时区，不随机器设置变化
    fn tz() -> TimeZone {
        TimeZone::fixed(Offset::constant(8))
    }

    fn at(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        DateTime::constant(y, m, d, h, min, 0, 0)
            .to_zoned_datetime(tz())
            .unwrap()
    }

    #[test]
    fn daily_is_today_when_still_ahead_and_tomorrow_otherwise() {
        let tz = tz();
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(
            next_daily_after(&tz, &now, 10, 0),
            Some(at(2026, 12, 25, 10, 0))
        );
        assert_eq!(
            next_daily_after(&tz, &now, 9, 30),
            Some(at(2026, 12, 26, 9, 30))
        );
        assert_eq!(
            next_daily_after(&tz, &now, 0, 0),
            Some(at(2026, 12, 26, 0, 0))
        );
        let late = at(2026, 12, 31, 23, 59);
        assert_eq!(
            next_daily_after(&tz, &late, 23, 59),
            Some(at(2027, 1, 1, 23, 59))
        );
    }

    #[test]
    fn daily_with_impossible_time_has_no_next() {
        let tz = tz();
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(next_daily_after(&tz, &now, HOURS_PER_DAY, 0), None);
        assert_eq!(next_daily_after(&tz, &now, 9, MINUTES_PER_HOUR), None);
        assert_eq!(next_daily_after(&tz, &now, -1, 0), None);
    }

    #[test]
    fn hourly_rounds_up_to_the_next_whole_hour() {
        let tz = tz();
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(next_hourly_after(&tz, &now), Some(at(2026, 12, 25, 10, 0)));
        // 恰好在整点上也算已过，下一个是再下一个整点
        let sharp = at(2026, 12, 25, 9, 0);
        assert_eq!(
            next_hourly_after(&tz, &sharp),
            Some(at(2026, 12, 25, 10, 0))
        );
        let last = at(2026, 12, 31, 23, 15);
        assert_eq!(next_hourly_after(&tz, &last), Some(at(2027, 1, 1, 0, 0)));
        let with_nanos = sharp.checked_add(500.milliseconds()).unwrap();
        assert_eq!(
            next_hourly_after(&tz, &with_nanos),
            Some(at(2026, 12, 25, 10, 0))
        );
    }

    #[test]
    fn yearly_picks_this_year_or_next_year() {
        let tz = tz();
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(
            next_yearly_after(&tz, &now, 10, 1, 9, 0),
            Some(at(2027, 10, 1, 9, 0))
        );
        assert_eq!(
            next_yearly_after(&tz, &now, 1, 1, 0, 0),
            Some(at(2027, 1, 1, 0, 0))
        );
        // 当天还没到点，仍是今年
        assert_eq!(
            next_yearly_after(&tz, &now, 12, 25, 20, 0),
            Some(at(2026, 12, 25, 20, 0))
        );
        assert_eq!(next_yearly_after(&tz, &now, 13, 1, 9, 0), None);
        assert_eq!(next_yearly_after(&tz, &now, 12, 25, 25, 0), None);
    }

    #[test]
    fn yearly_feb_29_only_fires_in_leap_years() {
        let tz = tz();
        let now = at(2026, 1, 1, 0, 0);
        assert_eq!(
            next_yearly_after(&tz, &now, 2, 29, 9, 0),
            Some(at(2028, 2, 29, 9, 0))
        );
        // 2100 不是闰年，跨过它到 2104
        let before = at(2099, 3, 1, 0, 0);
        assert_eq!(
            next_yearly_after(&tz, &before, 2, 29, 9, 0),
            Some(at(2104, 2, 29, 9, 0))
        );
        assert_eq!(next_yearly_after(&tz, &now, 2, 30, 9, 0), None);
    }

    #[test]
    fn rule_next_dispatches_by_variant() {
        let tz = tz();
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(
            Rule::Hourly.next_after(&tz, &now),
            Some(at(2026, 12, 25, 10, 0))
        );
        let daily = Rule::Daily {
            hour: 10,
            minute: 15,
        };
        assert_eq!(daily.next_after(&tz, &now), Some(at(2026, 12, 25, 10, 15)));
        let may_day = Rule::Yearly {
            month: 5,
            day: 1,
            hour: 8,
            minute: 0,
        };
        assert_eq!(may_day.next_after(&tz, &now), Some(at(2027, 5, 1, 8, 0)));
        let once = Rule::Once(at(2026, 12, 25, 10, 0));
        assert_eq!(once.next_after(&tz, &now), Some(at(2026, 12, 25, 10, 0)));
        let past = Rule::Once(now.clone());
        assert_eq!(past.next_after(&tz, &now), None);
    }

    #[test]
    fn crossed_only_inside_the_window_after_the_last_tick() {
        let due = at(2026, 12, 25, 10, 0);
        let just_before = at(2026, 12, 25, 9, 59);
        let a_bit_after = due.checked_add(1.second()).unwrap();
        assert!(crossed(Some(&just_before), &due, &due));
        assert!(crossed(Some(&just_before), &due, &a_bit_after));
        // 到期时刻不晚于上次检查：那是以前处理过的，不再触发
        assert!(!crossed(Some(&due), &due, &a_bit_after));
        assert!(!crossed(Some(&a_bit_after), &due, &a_bit_after));
        // 还没到
        let much_before = at(2026, 12, 25, 9, 0);
        assert!(!crossed(Some(&much_before), &due, &just_before));
        // 从没检查过
        let next_day = at(2026, 12, 26, 9, 0);
        assert!(!crossed(None, &due, &next_day));
    }

    #[test]
    fn timer_fires_once_then_moves_on() {
        let daily = Rule::Daily {
            hour: 10,
            minute: 0,
        };
        let now = at(2026, 12, 25, 9, 30);
        let mut timer = Timer::new(tz(), daily.clone(), &now);
        assert_eq!(timer.rule(), &daily);
        assert_eq!(timer.next_due(), Some(at(2026, 12, 25, 10, 0)));
        assert!(!timer.due(Some(&now), &at(2026, 12, 25, 9, 59)));
        let just_before = at(2026, 12, 25, 9, 59);
        let due = at(2026, 12, 25, 10, 0);
        assert!(timer.due(Some(&just_before), &due));
        // 到期后没重新排下一轮之前，不会再报到期
        assert!(!timer.due(Some(&due), &at(2026, 12, 25, 10, 1)));
        let after = at(2026, 12, 25, 10, 1);
        assert!(timer.reschedule(&after));
        assert_eq!(timer.next_due(), Some(at(2026, 12, 26, 10, 0)));
        assert!(!timer.due(Some(&after), &at(2026, 12, 25, 23, 0)));
    }

    #[test]
    fn timer_for_a_past_once_rule_has_nothing_left() {
        let now = at(2026, 12, 25, 9, 30);
        let mut timer = Timer::new(tz(), Rule::Once(at(2026, 12, 25, 9, 0)), &now);
        assert_eq!(timer.next_due(), None);
        assert!(!timer.due(Some(&now), &at(2026, 12, 25, 10, 0)));
        assert!(!timer.reschedule(&at(2026, 12, 25, 10, 0)));
        assert_eq!(timer.next_due(), None);
    }
}
