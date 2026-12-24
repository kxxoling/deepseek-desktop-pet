//! 每只宠物各自的一份设置：只收影响单个窗口的几项（不透明度、播放速率、锁定、SHIFT 拖动、省电、甩出力度）。
//! 在宠物身上右键改的是被右键的那一只，只写进它自己这一份；托盘菜单里的「设置」是全局默认值，改动会套用到所有窗口，
//! 之后新增的宠物也从全局默认值起步。声音、提醒、AI 这些整个程序共用的设置不在这里。
//! 存档与 `pet_positions` 按同一个顺序保存，启动时按新增的先后逐只还回去。

use serde_json::Value;

/// 存档的 config 键
pub const KEY: &str = "pet_settings";
/// 省电开启时的闲置秒数（关闭为 0）
pub const POWER_ON_SECS: u64 = 30;

/// 一只宠物的窗口级设置
#[derive(Clone, Debug, PartialEq)]
pub struct PetSettings {
    pub opacity: f64,
    pub speed: f64,
    pub lock: bool,
    pub shift_only: bool,
    pub power_save_idle_secs: u64,
    pub throw_strength: f64,
}

impl Default for PetSettings {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            speed: 1.0,
            lock: false,
            shift_only: false,
            power_save_idle_secs: 0,
            throw_strength: 1.0,
        }
    }
}

impl PetSettings {
    /// 全局默认值：config 顶层的那几个键
    pub fn global() -> Self {
        Self::from_lookup(crate::config::get)
    }

    /// 按全局默认值用的键名，从 `get` 里逐个取值；缺的、类型不对的用默认值
    pub fn from_lookup(get: impl Fn(&str) -> Option<Value>) -> Self {
        let num = |key: &str| get(key).and_then(|value| value.as_f64());
        let flag = |key: &str| get(key).and_then(|value| value.as_bool());
        Self {
            opacity: num("opacity").map_or(1.0, crate::config::clamp_opacity),
            speed: num("playback_speed").unwrap_or(1.0),
            lock: flag("lock_position").unwrap_or(false),
            shift_only: flag("shift_drag_only").unwrap_or(false),
            power_save_idle_secs: num("power_saving_idle_secs").map_or(0, |v| v.max(0.0) as u64),
            throw_strength: num("throw_strength").map_or(1.0, crate::physics::clamp_throw_strength),
        }
    }

    /// 这个设置名是不是窗口级的：是的话托盘菜单改它时要把所有宠物的那一份一起换成新的全局值
    pub fn is_window_level(name: &str) -> bool {
        matches!(
            name,
            "opacity" | "speed" | "lock" | "shift" | "power" | "throw"
        )
    }

    /// 套用菜单里的一项改动；名字不认识或档位值不合法时什么都不改并返回 `false`
    pub fn apply(&mut self, name: &str, value: &str) -> bool {
        // 档位值以整数百分比编码，避免 ID 里出现小数点
        let percent = value.parse::<i64>().ok().and_then(|v| {
            (1..=200)
                .contains(&v)
                .then_some(f64::from(v as u32) / 100.0)
        });
        match name {
            "opacity" => {
                let Some(v) = percent else {
                    return false;
                };
                self.opacity = crate::config::clamp_opacity(v);
            }
            "speed" => {
                let Some(v) = percent else {
                    return false;
                };
                self.speed = v.clamp(1.0, 2.0);
            }
            // 开关项翻转当前值
            "lock" => self.lock = !self.lock,
            "shift" => self.shift_only = !self.shift_only,
            "power" => {
                self.power_save_idle_secs = if self.power_save_idle_secs == 0 {
                    POWER_ON_SECS
                } else {
                    0
                };
            }
            "throw" => {
                let Ok(index) = value.parse::<usize>() else {
                    return false;
                };
                let Some(&(_, v)) = crate::physics::THROW_LEVELS.get(index) else {
                    return false;
                };
                self.throw_strength = v;
            }
            _ => return false,
        }
        true
    }

    /// 存档用的对象，键名与全局默认值相同
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "opacity": self.opacity,
            "playback_speed": self.speed,
            "lock_position": self.lock,
            "shift_drag_only": self.shift_only,
            "power_saving_idle_secs": self.power_save_idle_secs,
            "throw_strength": self.throw_strength,
        })
    }

    /// 从存档的对象读回来；不是对象就算读不出
    pub fn from_value(value: &Value) -> Option<Self> {
        value.as_object()?;
        Some(Self::from_lookup(|key| value.get(key).cloned()))
    }
}

/// 一串宠物的设置存成数组，顺序与 `pet_positions` 一致
pub fn list_to_value(list: &[PetSettings]) -> Value {
    Value::Array(list.iter().map(PetSettings::to_value).collect())
}

/// 读回存档的数组；不是数组就当没有存档，读不出的那一项用默认值
pub fn list_from_value(value: &Value) -> Vec<PetSettings> {
    value.as_array().map_or_else(Vec::new, |list| {
        list.iter()
            .map(|item| PetSettings::from_value(item).unwrap_or_default())
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PetSettings {
        PetSettings {
            opacity: 0.7,
            speed: 1.5,
            lock: true,
            shift_only: true,
            power_save_idle_secs: POWER_ON_SECS,
            throw_strength: 1.5,
        }
    }

    /// 一份带着全部键的 config 形状
    fn values(json: &str) -> impl Fn(&str) -> Option<Value> {
        let map: serde_json::Map<String, Value> = serde_json::from_str(json).unwrap();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn lookup_reads_the_global_keys_and_falls_back_to_defaults() {
        let got = PetSettings::from_lookup(values(
            r#"{"opacity":0.6,"playback_speed":1.25,"lock_position":true,"shift_drag_only":true,"power_saving_idle_secs":45,"throw_strength":1.5}"#,
        ));
        assert_eq!(
            got,
            PetSettings {
                opacity: 0.6,
                speed: 1.25,
                lock: true,
                shift_only: true,
                power_save_idle_secs: 45,
                throw_strength: 1.5,
            }
        );
        // 没有存档、类型不对、超出范围的值：用默认值或夹到范围内
        assert_eq!(PetSettings::from_lookup(|_| None), PetSettings::default());
        let odd = PetSettings::from_lookup(values(
            r#"{"opacity":0.5,"playback_speed":"fast","lock_position":"yes","shift_drag_only":1,"power_saving_idle_secs":-5,"throw_strength":"x"}"#,
        ));
        assert_eq!(
            odd,
            PetSettings {
                opacity: 0.5,
                ..PetSettings::default()
            }
        );
        let clamped = PetSettings::from_lookup(values(
            r#"{"opacity":0.01,"playback_speed":9.0,"power_saving_idle_secs":30.7,"throw_strength":0.1}"#,
        ));
        assert_eq!(clamped.opacity, crate::config::OPACITY_MIN);
        assert_eq!(clamped.power_save_idle_secs, 30);
        assert_eq!(
            clamped.throw_strength,
            crate::physics::clamp_throw_strength(0.1)
        );
    }

    #[test]
    fn apply_changes_levels_and_flips_switches() {
        let mut s = PetSettings::default();
        assert!(s.apply("opacity", "70"));
        assert_eq!(s.opacity, 0.7);
        assert!(s.apply("speed", "175"));
        assert_eq!(s.speed, 1.75);
        assert!(s.apply("opacity", "5"));
        assert_eq!(s.opacity, crate::config::OPACITY_MIN);
        assert!(s.apply("speed", "200"));
        assert_eq!(s.speed, 2.0);
        assert!(s.apply("lock", ""));
        assert!(s.apply("shift", ""));
        assert!(s.apply("power", ""));
        assert!(s.lock);
        assert!(s.shift_only);
        assert_eq!(s.power_save_idle_secs, POWER_ON_SECS);
        // 再点一次开关是关掉
        assert!(s.apply("lock", ""));
        assert!(!s.lock);
        assert!(s.apply("power", ""));
        assert_eq!(s.power_save_idle_secs, 0);
        assert!(s.apply("throw", "2"));
        assert_eq!(s.throw_strength, crate::physics::THROW_LEVELS[2].1);
    }

    #[test]
    fn apply_rejects_unknown_names_and_bad_levels() {
        let mut s = sample();
        for (name, value) in [
            ("opacity", "0"),
            ("opacity", "201"),
            ("opacity", "abc"),
            ("opacity", ""),
            ("speed", ""),
            ("throw", "9"),
            ("throw", "-1"),
            ("throw", "x"),
            ("sound", ""),
            ("tts", ""),
            ("vol", "70"),
            ("", ""),
        ] {
            assert!(!s.apply(name, value), "{name}.{value}");
            assert_eq!(s, sample(), "{name}.{value} 不该改动任何值");
        }
        for name in ["opacity", "speed", "lock", "shift", "power", "throw"] {
            assert!(PetSettings::is_window_level(name), "{name}");
        }
        // 整个程序一份的设置不在这一组里
        for name in [
            "sound",
            "tts",
            "vol",
            "idle",
            "clicktalk",
            "chance",
            "image",
            "imgscale",
            "todorem",
            "festrem",
            "weather",
            "chime",
            "explain",
            "",
        ] {
            assert!(!PetSettings::is_window_level(name), "{name}");
        }
    }

    #[test]
    fn saved_list_round_trips_and_skips_bad_entries() {
        let list = vec![sample(), PetSettings::default()];
        let value = list_to_value(&list);
        assert_eq!(list_from_value(&value), list);
        assert_eq!(value[0]["opacity"], serde_json::json!(0.7));
        assert_eq!(value[0]["lock_position"], serde_json::json!(true));
        // 读不出的那一项按默认值，位置不乱
        let mixed = serde_json::json!([{"opacity":0.3}, "junk", 7, null, {"playback_speed":1.5,"lock_position":true}]);
        assert_eq!(
            list_from_value(&mixed),
            vec![
                PetSettings {
                    opacity: 0.3,
                    ..PetSettings::default()
                },
                PetSettings::default(),
                PetSettings::default(),
                PetSettings::default(),
                PetSettings {
                    speed: 1.5,
                    lock: true,
                    ..PetSettings::default()
                },
            ]
        );
        assert_eq!(
            list_from_value(&serde_json::json!({"opacity":1})),
            Vec::new()
        );
        assert_eq!(list_from_value(&Value::Null), Vec::new());
        assert_eq!(PetSettings::from_value(&serde_json::json!("x")), None);
    }
}
