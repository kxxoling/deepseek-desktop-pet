//! 待办提醒：config `todos` 里每条待办有要做的事和到点时间，到点后宠物用气泡提醒并朗读，提醒过的待办随之从配置里移除。
//! 到点时间有三种写法：完整的「2026-12-31 09:00」；只有时刻的「09:00」，指今天，今天已经过了就是明天；相对的「+90m」「+2h」「+3d」，指从现在起这么久之后。
//! 都按本地时区算。

use jiff::ToSpan;
use jiff::ZonedDateTime;
use jiff::civil::{Date, Time};
use jiff::fmt::strtime;
use serde_json::{Value, json};

/// 一条待办
#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub text: String,
    /// 到点时刻
    pub due: ZonedDateTime,
    /// 配置里写的到点时间的原文；写回配置时原样保留，读的时候再按当时的当前时间解释
    pub at: String,
}

/// 提醒气泡停留的秒数
pub const REMINDER_SECS: f64 = 12.0;

/// 相对时间各单位的上限，防止手滑写出离谱的数字
const MAX_RELATIVE: i64 = 10_000;

/// 把配置里的到点时间写法解释成一个时刻；写法不对时返回 `None`
pub fn parse_due(spec: &str, now: &ZonedDateTime) -> Option<ZonedDateTime> {
    let tz = now.time_zone().clone();
    let spec = spec.trim();
    if let Some(rest) = spec.strip_prefix('+') {
        let (amount, unit) = rest.split_at(
            rest.find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len()),
        );
        let amount: i64 = amount.parse().ok()?;
        if !(0..=MAX_RELATIVE).contains(&amount) {
            return None;
        }
        let span = match unit {
            "m" => amount.minutes(),
            "h" => amount.hours(),
            "d" => amount.days(),
            _ => return None,
        };
        return now.checked_add(span).ok();
    }
    let full = strtime::parse("%Y-%m-%d %H:%M", spec)
        .ok()
        .and_then(|t| t.to_datetime().ok());
    if let Some(dt) = full {
        return dt.to_zoned_datetime(tz).ok();
    }
    let time = strtime::parse("%H:%M", spec).ok()?.to_time().ok()?;
    let today = at_time(now.date(), time, &tz)?;
    if today > *now {
        return Some(today);
    }
    at_time(now.date().tomorrow().ok()?, time, &tz)
}

/// `date` 那天的 `time` 时刻
fn at_time(date: Date, time: Time, tz: &jiff::tz::TimeZone) -> Option<ZonedDateTime> {
    date.to_datetime(time).to_zoned_datetime(tz.clone()).ok()
}

/// 从配置值里读出一条待办；字段缺失或时间写法不对时返回 `None`
pub fn parse_todo(value: &Value, now: &ZonedDateTime) -> Option<Todo> {
    let text = value.get("text")?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let at = value.get("at")?.as_str()?.trim().to_string();
    let due = parse_due(&at, now)?;
    Some(Todo {
        text: text.to_string(),
        due,
        at,
    })
}

/// 从配置值读出待办列表；写得不完整的条目跳过
pub fn todos_from_value(value: Option<&Value>) -> Vec<Todo> {
    let now = ZonedDateTime::now();
    value
        .and_then(|v| v.as_array())
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|item| parse_todo(item, &now))
                .collect()
        })
}

/// 把待办列表写回配置值的形状
pub fn to_value(todos: &[Todo]) -> Value {
    Value::Array(
        todos
            .iter()
            .map(|t| json!({ "text": t.text, "at": t.at }))
            .collect(),
    )
}

/// 取出这一轮到点该提醒的待办文字。它们，连同上一次检查之前就已经过了时刻、没来得及提醒的，都从列表里移除；
/// 还没到点的留着
pub fn take_due(todos: &mut Vec<Todo>, last: &ZonedDateTime, now: &ZonedDateTime) -> Vec<String> {
    let (upcoming, lapsed): (Vec<Todo>, Vec<Todo>) =
        todos.iter().cloned().partition(|t| t.due > *now);
    *todos = upcoming;
    lapsed
        .iter()
        .filter(|t| t.due > *last)
        .map(|t| t.text.clone())
        .collect()
}

/// 提醒气泡里显示的那句话
pub fn reminder_line(text: &str) -> String {
    format!("到点啦：{text}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    fn tz() -> TimeZone {
        TimeZone::fixed(jiff::tz::Offset::constant(8))
    }

    fn at(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        DateTime::constant(y, m, d, h, min, 0, 0)
            .to_zoned_datetime(tz())
            .unwrap()
    }

    #[test]
    fn full_date_time_is_taken_as_written() {
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(
            parse_due("2026-12-31 09:00", &now),
            Some(at(2026, 12, 31, 9, 0))
        );
        assert_eq!(
            parse_due("  2027-01-01 00:00  ", &now),
            Some(at(2027, 1, 1, 0, 0))
        );
        // 过去的时刻也照样解释，是否还要提醒由调用方按「是不是刚到点」判断
        assert_eq!(
            parse_due("2020-01-01 08:00", &now),
            Some(at(2020, 1, 1, 8, 0))
        );
        assert_eq!(parse_due("2026-13-01 08:00", &now), None);
        // 小时不补零也认
        assert_eq!(
            parse_due("2026-12-31 9:00", &now),
            Some(at(2026, 12, 31, 9, 0))
        );
    }

    #[test]
    fn time_only_means_today_or_tomorrow() {
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(parse_due("10:00", &now), Some(at(2026, 12, 25, 10, 0)));
        assert_eq!(parse_due("09:30", &now), Some(at(2026, 12, 26, 9, 30)));
        assert_eq!(parse_due("09:00", &now), Some(at(2026, 12, 26, 9, 0)));
        // 跨年
        let late = at(2026, 12, 31, 23, 59);
        assert_eq!(parse_due("00:01", &late), Some(at(2027, 1, 1, 0, 1)));
        assert_eq!(parse_due("24:00", &now), None);
        assert_eq!(parse_due("9:00", &now), Some(at(2026, 12, 26, 9, 0)));
        assert_eq!(parse_due("上午 9 点", &now), None);
    }

    #[test]
    fn relative_time_counts_from_now() {
        let now = at(2026, 12, 25, 9, 30);
        assert_eq!(parse_due("+90m", &now), Some(at(2026, 12, 25, 11, 0)));
        assert_eq!(parse_due("+2h", &now), Some(at(2026, 12, 25, 11, 30)));
        assert_eq!(parse_due("+3d", &now), Some(at(2026, 12, 28, 9, 30)));
        assert_eq!(parse_due("+0m", &now), Some(now.clone()));
        for bad in ["+", "+90", "+90x", "+m", "-5m", "++5m", "+99999999999999m"] {
            assert_eq!(parse_due(bad, &now), None, "{bad} 不该被接受");
        }
        let too_long = format!("+{}m", MAX_RELATIVE + 1);
        assert_eq!(parse_due(&too_long, &now), None);
        let longest = format!("+{MAX_RELATIVE}m");
        assert_eq!(
            parse_due(&longest, &now),
            now.checked_add(MAX_RELATIVE.minutes()).ok()
        );
    }

    #[test]
    fn todo_needs_text_and_a_valid_time() {
        let now = at(2026, 12, 25, 9, 30);
        let ok = json!({ "text": " 取快递 ", "at": "10:00" });
        assert_eq!(
            parse_todo(&ok, &now),
            Some(Todo {
                text: "取快递".to_string(),
                due: at(2026, 12, 25, 10, 0),
                at: "10:00".to_string(),
            })
        );
        for bad in [
            json!({ "text": "取快递" }),
            json!({ "at": "10:00" }),
            json!({ "text": "   ", "at": "10:00" }),
            json!({ "text": "取快递", "at": " sometime " }),
            json!({ "text": 42, "at": "10:00" }),
            json!({ "text": "取快递", "at": 1000 }),
            json!("not an object"),
        ] {
            assert_eq!(parse_todo(&bad, &now), None, "{bad} 不该成为待办");
        }
    }

    #[test]
    fn todo_list_round_trips_through_config_value() {
        let now = at(2026, 12, 25, 9, 30);
        let value = json!([{ "text": "取快递", "at": "+30m" }, { "text": "开会", "at": "2026-12-26 10:00" }]);
        let todos: Vec<Todo> = value
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| parse_todo(v, &now))
            .collect();
        assert_eq!(todos.len(), 2);
        assert_eq!(to_value(&todos), value);
        assert_eq!(to_value(&[]), json!([]));
    }

    #[test]
    fn todo_list_comes_from_config_value() {
        let value = json!([{ "text": "取快递", "at": "+30m" }, { "text": "开会" }, "junk"]);
        let todos = todos_from_value(Some(&value));
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].text, "取快递");
        assert_eq!(todos[0].at, "+30m");
        assert_eq!(todos_from_value(Some(&json!("junk"))), []);
        assert_eq!(todos_from_value(None), []);
    }

    #[test]
    fn take_due_removes_fired_and_missed_but_keeps_future() {
        let now = at(2026, 12, 25, 10, 0);
        let last = at(2026, 12, 25, 9, 59);
        let mut todos = vec![
            Todo {
                text: "刚到点".to_string(),
                due: at(2026, 12, 25, 10, 0),
                at: String::new(),
            },
            Todo {
                text: "早错过".to_string(),
                due: at(2026, 12, 25, 9, 30),
                at: String::new(),
            },
            Todo {
                text: "还没到".to_string(),
                due: at(2026, 12, 25, 10, 1),
                at: String::new(),
            },
            Todo {
                text: "以后".to_string(),
                due: at(2026, 12, 26, 10, 0),
                at: String::new(),
            },
        ];
        let texts = take_due(&mut todos, &last, &now);
        // 只提醒刚到点的那条；错过的丢弃不提醒，提醒过的与错过的都不再保留
        assert_eq!(texts, ["刚到点"]);
        let left: Vec<&str> = todos.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(left, ["还没到", "以后"]);
        assert_eq!(take_due(&mut todos, &last, &now), [] as [String; 0]);
    }

    #[test]
    fn reminder_line_quotes_the_todo() {
        assert_eq!(reminder_line("取快递"), "到点啦：取快递");
    }
}
