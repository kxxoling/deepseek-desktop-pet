//! 每日一签：右键菜单里抽一支签，宠物用气泡报出四句签诗和白话解签，并朗读出来。
//! 同一天抽到的总是同一支：签号由日期算出来，当天重复抽只是把这支签再报一遍，第二天才换。

use jiff::ZonedDateTime;

/// 一支签
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lot {
    /// 等级
    pub rank: &'static str,
    /// 签题，两个字
    pub title: &'static str,
    /// 四句七言签诗
    pub verse: [&'static str; 4],
    /// 白话解签
    pub reading: &'static str,
}

/// 全部的签
pub const LOTS: &[Lot] = &[
    Lot {
        rank: "上上签",
        title: "顺风",
        verse: [
            "长风万里送轻舟",
            "两岸青山一路秋",
            "此去前程无阻隔",
            "扬帆直到水东头",
        ],
        reading: "眼下的事顺势而为就好，越少勉强越顺利。",
    },
    Lot {
        rank: "上上签",
        title: "久晴",
        verse: [
            "连日阴云一夜收",
            "檐前滴水报晴柔",
            "晒开旧箧书香出",
            "坐看庭花次第稠",
        ],
        reading: "压了一阵子的事要见分晓了，结果是好的。",
    },
    Lot {
        rank: "上签",
        title: "遇水",
        verse: [
            "山行忽听石间泉",
            "涓涓不歇自成川",
            "莫嫌眼下水声小",
            "汇入江河浪拍天",
        ],
        reading: "现在不起眼的积累，往后会成了不得的底气。",
    },
    Lot {
        rank: "上签",
        title: "灯明",
        verse: [
            "夜读孤灯一豆红",
            "风摇不定影玲珑",
            "添得青油心稍定",
            "窗纸渐白五更钟",
        ],
        reading: "熬人的事快到头了，再撑一撑天就亮。",
    },
    Lot {
        rank: "中签",
        title: "渡口",
        verse: [
            "野渡无人舟自横",
            "潮来潮去不曾停",
            "船家未必知何处",
            "且向沙头问钓翁",
        ],
        reading: "眼下拿不定主意不要紧，多问一句路就清楚了。",
    },
    Lot {
        rank: "中签",
        title: "半山",
        verse: [
            "行到山腰日已斜",
            "上头云绕下头花",
            "登顶固然风景好",
            "歇脚亭前一盏茶",
        ],
        reading: "进退都可以，别急，歇够了再走也不迟。",
    },
    Lot {
        rank: "下签",
        title: "雾行",
        verse: [
            "晓雾沉沉不见村",
            "脚前十步即迷津",
            "急赶往往多绕路",
            "不如静待日一轮",
        ],
        reading: "今天不宜拍板，看不清的事先放着，等雾散。",
    },
    Lot {
        rank: "下签",
        title: "空网",
        verse: [
            "临流撒网一整天",
            "提起空空水滴滴",
            "鱼在深潭人立岸",
            "何如归去补衣眠",
        ],
        reading: "劳而无获的一天，早点收工，明天换个法子。",
    },
];

/// 把签文排成气泡里显示的几段：第一行是等级和签题，接着是四句签诗，最后一段是解签
pub fn compose(lot: &Lot) -> String {
    let mut lines = vec![format!("{}·{}", lot.rank, lot.title)];
    lines.extend(lot.verse.iter().map(|s| (*s).to_string()));
    lines.push(format!("解：{}", lot.reading));
    lines.join("\n")
}

/// FNV-1a 哈希，用来把日期散成签号
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes.iter().fold(OFFSET, |h, b| {
        let mixed = h ^ u64::from(*b);
        mixed.wrapping_mul(PRIME)
    })
}

/// `key` 对应第几支签；同一个 `key` 总是同一支，不同的 `key` 尽量分散到各支上
pub fn lot_index(key: &str, count: usize) -> Option<usize> {
    (count != 0).then(|| (fnv1a(key.as_bytes()) % count as u64) as usize)
}

/// 一天一个的抽签依据：本地日期，如 2026-12-25
pub fn day_key(now: &ZonedDateTime) -> String {
    now.strftime("%Y-%m-%d").to_string()
}

/// 这一天抽到的签
pub fn lot_for(key: &str) -> Option<&'static Lot> {
    LOTS.get(lot_index(key, LOTS.len())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    /// 签诗每句七个字
    const VERSE_CHARS: usize = 7;

    fn at(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        DateTime::constant(y, m, d, h, min, 0, 0)
            .to_zoned_datetime(TimeZone::fixed(jiff::tz::Offset::constant(8)))
            .unwrap()
    }

    #[test]
    fn every_lot_is_complete_and_verses_are_seven_characters_long() {
        assert!(LOTS.len() >= 2);
        for lot in LOTS {
            assert!(
                lot.verse.iter().all(|l| l.chars().count() == VERSE_CHARS),
                "{:?}",
                lot.verse
            );
            assert_eq!(lot.title.chars().count(), 2);
            assert_ne!(lot.reading, "");
        }
        let ranks: Vec<&str> = LOTS.iter().map(|l| l.rank).collect();
        for rank in ["上上签", "上签", "中签", "下签"] {
            assert!(ranks.contains(&rank), "缺少等级 {rank}");
        }
    }

    #[test]
    fn compose_puts_rank_first_and_reading_last() {
        let text = compose(&LOTS[0]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2 + LOTS[0].verse.len());
        assert_eq!(lines[0], "上上签·顺风");
        assert_eq!(lines[1], LOTS[0].verse[0]);
        assert_eq!(lines[4], LOTS[0].verse[3]);
        assert_eq!(lines[5], format!("解：{}", LOTS[0].reading));
    }

    #[test]
    fn lot_index_is_stable_and_spread() {
        assert_eq!(
            lot_index("2026-12-25", LOTS.len()),
            lot_index("2026-12-25", LOTS.len())
        );
        assert_eq!(lot_index("", 1), Some(0));
        assert_eq!(lot_index("anything", 0), None);
        // 十个不同的日子至少落到几支不同的签上，而不是全挤在一支
        let picks: Vec<usize> = (1..=10)
            .map(|d| lot_index(&format!("2026-01-{d:02}"), LOTS.len()).unwrap())
            .collect();
        assert!(
            picks.iter().any(|p| *p != picks[0]),
            "全落在同一支签上：{picks:?}"
        );
        for p in picks {
            assert!(p < LOTS.len());
        }
    }

    #[test]
    fn day_key_is_the_local_calendar_date() {
        assert_eq!(day_key(&at(2026, 12, 25, 0, 0)), "2026-12-25");
        assert_eq!(day_key(&at(2026, 12, 25, 23, 59)), "2026-12-25");
        assert_eq!(day_key(&at(2027, 1, 1, 0, 0)), "2027-01-01");
    }

    #[test]
    fn lot_for_day_is_always_one_of_the_lots() {
        let mut seen = std::collections::HashSet::new();
        for d in 1..=28 {
            let lot = lot_for(&format!("2026-02-{d:02}")).unwrap();
            assert!(LOTS.contains(lot));
            seen.insert(compose(lot));
        }
        // 一个月里不会每天都抽到同一支
        assert!(seen.len() > 1, "一个月只抽到 {} 种签", seen.len());
    }
}
