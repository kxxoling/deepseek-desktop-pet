//! 节日提醒：到了固定日期的节日，宠物在早上用气泡说一句节日祝福。
//! 内置的节日都是公历固定日期；农历节日（春节、中秋等）每年日期不同，这里没有收录。
//! 除了内置的，config `custom_festivals` 里可以按「月/日 名称」的写法添加自己的纪念日。

use jiff::civil::Date;

/// 内置节日的祝福在几点说
pub const GREETING_HOUR: i32 = 9;

/// 一个节日
#[derive(Clone, Debug, PartialEq)]
pub struct Festival {
    pub month: i32,
    pub day: i32,
    pub name: String,
}

/// 内置的公历固定日期节日：(月, 日, 名称)
pub const BUILTIN_FESTIVALS: &[(i32, i32, &str)] = &[
    (1, 1, "元旦"),
    (2, 14, "情人节"),
    (3, 8, "妇女节"),
    (4, 1, "愚人节"),
    (5, 1, "劳动节"),
    (5, 4, "青年节"),
    (6, 1, "儿童节"),
    (9, 10, "教师节"),
    (10, 1, "国庆节"),
    (12, 24, "平安夜"),
    (12, 25, "圣诞节"),
];

/// `date` 这一天有哪些节日：内置的，加上 `custom` 里落在这一天的
pub fn festivals_on(date: Date, custom: &[Festival]) -> Vec<Festival> {
    let (month, day) = (i32::from(date.month()), i32::from(date.day()));
    BUILTIN_FESTIVALS
        .iter()
        .filter(|(m, d, _)| *m == month && *d == day)
        .map(|(m, d, name)| Festival {
            month: *m,
            day: *d,
            name: (*name).to_string(),
        })
        .chain(
            custom
                .iter()
                .filter(|f| f.month == month && f.day == day)
                .cloned(),
        )
        .collect()
}

/// 解析一条自定义节日的写法，如「5/20 网络情人节」；日期不合法或没有名称时返回 `None`
pub fn parse_custom(spec: &str) -> Option<(i32, i32, String)> {
    let (date, name) = spec.trim().split_once(char::is_whitespace)?;
    let (month, day) = date.split_once('/')?;
    let (month, day) = (month.parse::<i32>().ok()?, day.parse::<i32>().ok()?);
    let name = name.trim();
    // 借一个闰年来检查日期是否真实存在，2 月 29 日因此是合法的
    let (month, day) = (i8::try_from(month).ok()?, i8::try_from(day).ok()?);
    if name.is_empty() || Date::new(2000, month, day).is_err() {
        return None;
    }
    let (month, day) = (i32::from(month), i32::from(day));
    Some((month, day, name.to_string()))
}

/// 从 config `custom_festivals` 的配置值里读出自定义节日；写法不对的条目跳过
pub fn custom_from_value(value: Option<&serde_json::Value>) -> Vec<Festival> {
    value
        .and_then(|v| v.as_array())
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|item| item.as_str())
                .filter_map(|spec| {
                    let (month, day, name) = parse_custom(spec)?;
                    Some(Festival { month, day, name })
                })
                .collect()
        })
}

/// 节日祝福的那句话
pub fn greeting(name: &str) -> String {
    format!("今天是{name}，节日快乐！")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn date(y: i16, m: i8, d: i8) -> Date {
        Date::constant(y, m, d)
    }

    #[test]
    fn builtin_festivals_are_found_by_month_and_day() {
        let national = festivals_on(date(2026, 10, 1), &[]);
        assert_eq!(national.len(), 1);
        assert_eq!(national[0].name, "国庆节");
        assert_eq!(festivals_on(date(2026, 10, 2), &[]), []);
        // 年份无关
        assert_eq!(
            festivals_on(date(2030, 1, 1), &[]),
            festivals_on(date(2026, 1, 1), &[])
        );
    }

    #[test]
    fn custom_festivals_are_added_unless_duplicated() {
        let own = Festival {
            month: 10,
            day: 1,
            name: "纪念日".to_string(),
        };
        let both = festivals_on(date(2026, 10, 1), std::slice::from_ref(&own));
        assert_eq!(both.len(), 2);
        assert_eq!(both[1], own);
        assert_eq!(festivals_on(date(2026, 10, 2), &[own]), []);
    }

    #[test]
    fn custom_spec_needs_valid_date_and_name() {
        assert_eq!(
            parse_custom("5/20 网络情人节"),
            Some((5, 20, "网络情人节".to_string()))
        );
        assert_eq!(
            parse_custom("  12/31   跨年夜 "),
            Some((12, 31, "跨年夜".to_string()))
        );
        // 日期和名称之间是制表符也行
        assert_eq!(
            parse_custom("5/20\t网络情人节"),
            Some((5, 20, "网络情人节".to_string()))
        );
        for bad in [
            "5/20",
            "5 网络情人节",
            "5-20 网络",
            "13/1 节日",
            "0/1 节日",
            "2/30 节日",
            "5/20   ",
            "网络情人节",
            "",
        ] {
            assert_eq!(parse_custom(bad), None, "{bad:?} 不该被接受");
        }
    }

    #[test]
    fn custom_festivals_come_from_config_value() {
        let value = json!(["5/20 网络情人节", "坏的", 42, "10/1 国庆节"]);
        let custom = custom_from_value(Some(&value));
        assert_eq!(custom.len(), 2);
        assert_eq!((custom[0].month, custom[0].day), (5, 20));
        assert_eq!(custom[0].name, "网络情人节");
        assert_eq!(custom[1].name, "国庆节");
        // 闰年才有的日期也接受
        let leap = json!(["2/29 特别的日子"]);
        assert_eq!(custom_from_value(Some(&leap)).len(), 1);
        assert_eq!(custom_from_value(Some(&json!("junk"))), []);
        assert_eq!(custom_from_value(None), []);
    }

    #[test]
    fn greeting_names_the_festival() {
        assert_eq!(greeting("国庆节"), "今天是国庆节，节日快乐！");
    }
}
