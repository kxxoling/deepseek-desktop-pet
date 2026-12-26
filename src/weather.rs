//! 天气：用 IP 定位拿到所在城市，再查 Open-Meteo 的实时天气和今天的气温范围，宠物用气泡报一下。
//! 每天早上自动报一次，菜单里也可以随时问。位置可以在 config 里用 `weather_lat`、`weather_lon`、`weather_city` 写死，
//! 走代理上网时按 IP 定位会偏到别处，这时候就该写死。
//! 数据来自 Open-Meteo.com（CC BY 4.0），气泡末尾带一行出处。

use crate::http::{self, Error};

/// 天气接口：当前气温、湿度、天气代码，今天的最高最低气温和最大降水概率
pub const WEATHER_API: &str = "https://api.open-meteo.com/v1/forecast";
/// 按 IP 定位的接口（免费版只提供 HTTP）
pub const LOCATION_API: &str = "http://ip-api.com/json/?lang=zh-CN&fields=status,city,lat,lon";
/// 自动报天气的时刻
pub const REPORT_HOUR: i32 = 8;
/// 天气气泡停留的秒数
pub const WEATHER_SECS: f64 = 12.0;
/// 出处，随气泡一起显示
pub const ATTRIBUTION: &str = "数据来自 Open-Meteo.com";

/// 一次天气查询的结果
#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    /// 当前气温（摄氏度）
    pub temp: f64,
    /// 相对湿度（百分比）
    pub humidity: u32,
    /// WMO 天气代码
    pub code: u32,
    /// 今天最高、最低气温（摄氏度）
    pub t_max: f64,
    pub t_min: f64,
    /// 今天最大降水概率（百分比）
    pub rain_chance: u32,
}

/// 所在位置
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    pub city: String,
    pub lat: f64,
    pub lon: f64,
}

/// 拼出天气接口的请求地址
pub fn weather_url(lat: f64, lon: f64) -> String {
    format!(
        "{WEATHER_API}?latitude={lat}&longitude={lon}&current=temperature_2m,relative_humidity_2m,weather_code&daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max&timezone=auto&forecast_days=1"
    )
}

/// WMO 天气代码对应的中文说法。没列到的代码一律叫「多变天气」
pub fn wmo_text(code: u32) -> &'static str {
    match code {
        0 => "晴",
        1 | 2 => "多云",
        3 => "阴",
        45 | 48 => "雾",
        51..=57 => "毛毛雨",
        61..=67 => "雨",
        71..=77 => "雪",
        80..=82 => "阵雨",
        85 | 86 => "阵雪",
        95..=99 => "雷暴",
        _ => "多变天气",
    }
}

/// 从天气接口的 JSON 里读出需要的字段；缺字段或类型不对算传输错误
pub fn parse_weather(body: &str) -> Result<Weather, Error> {
    let value = http::parse_json(body)?;
    let number = |path: &[&str]| -> Result<f64, Error> {
        let mut cur = &value;
        for key in path {
            cur = cur
                .get(key)
                .ok_or_else(|| Error::Transport(format!("天气信息里缺少 {}", path.join("."))))?;
        }
        cur.as_f64()
            .ok_or_else(|| Error::Transport(format!("天气信息里的 {} 不是数字", path.join("."))))
    };
    let first = |path: &[&str]| -> Result<f64, Error> {
        let mut cur = &value;
        for key in path {
            cur = cur
                .get(key)
                .ok_or_else(|| Error::Transport(format!("天气信息里缺少 {}", path.join("."))))?;
        }
        cur.as_array()
            .and_then(|a| a.first())
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| {
                Error::Transport(format!("天气信息里的 {} 缺少今天的数值", path.join(".")))
            })
    };
    let weather = Weather {
        temp: number(&["current", "temperature_2m"])?,
        humidity: number(&["current", "relative_humidity_2m"])? as u32,
        code: number(&["current", "weather_code"])? as u32,
        t_max: first(&["daily", "temperature_2m_max"])?,
        t_min: first(&["daily", "temperature_2m_min"])?,
        rain_chance: first(&["daily", "precipitation_probability_max"])? as u32,
    };
    (weather.t_min <= weather.t_max)
        .then_some(weather)
        .ok_or_else(|| Error::Transport("天气信息里今天的最底气温高于最高气温".to_string()))
}

/// 从定位接口的 JSON 里读出城市和经纬度
pub fn parse_location(body: &str) -> Result<Location, Error> {
    let value = http::parse_json(body)?;
    if value.get("status").and_then(|v| v.as_str()) != Some("success") {
        return Err(Error::Transport("定位接口没有返回成功状态".to_string()));
    }
    let coordinate = |key: &str| -> Result<f64, Error> {
        value
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| Error::Transport(format!("定位信息里缺少 {key}")))
    };
    let city = value
        .get("city")
        .and_then(|v| v.as_str())
        .filter(|c| !c.is_empty())
        .ok_or_else(|| Error::Transport("定位信息里缺少城市名".to_string()))?;
    Ok(Location {
        city: city.to_string(),
        lat: coordinate("lat")?,
        lon: coordinate("lon")?,
    })
}

/// 用户在 config 里写死的位置：经纬度都写了才算
pub fn location_from_config(
    lat: Option<f64>,
    lon: Option<f64>,
    city: Option<String>,
) -> Option<Location> {
    let lat = lat?;
    let lon = lon?;
    Some(Location {
        city: city.unwrap_or_else(|| "你所在的地方".to_string()),
        lat,
        lon,
    })
}

/// 请求定位接口，`api` 做成参数便于测试
pub fn fetch_location_from(api: &str) -> Result<Location, Error> {
    parse_location(&http::get(api, &[])?.body)
}

/// 请求某个位置的天气，`api` 传完整地址便于测试
pub fn fetch_weather_from(api: &str) -> Result<Weather, Error> {
    parse_weather(&http::get(api, &[])?.body)
}

/// 气泡里报天气的话
pub fn report(weather: &Weather, place: &str) -> String {
    let Weather {
        temp,
        humidity,
        code,
        t_max,
        t_min,
        rain_chance,
    } = weather;
    format!(
        "{place}现在{}，{temp}°C，湿度 {humidity}%，降水概率 {rain_chance}%。今天 {t_min} ~ {t_max}°C。\n{ATTRIBUTION}",
        wmo_text(*code)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> serde_json::Value {
        json!({
            "current_units": {"temperature_2m": "°C"},
            "current": {"time": "2026-12-25T05:30", "temperature_2m": -4.5, "relative_humidity_2m": 31, "weather_code": 0},
            "daily": {
                "time": ["2026-12-25"],
                "temperature_2m_max": [-0.9],
                "temperature_2m_min": [-9.3],
                "precipitation_probability_max": [0]
            }
        })
    }

    /// 起一个本地服务回一段内容，返回它的地址
    fn serve(body: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let stream: &'static mut std::net::TcpStream = Box::leak(Box::new(stream));
            let mut text = Vec::new();
            let mut chunk = [0u8; 1024];
            while !text.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                text.extend_from_slice(&chunk[..n]);
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        });
        url
    }

    #[test]
    fn fetch_reads_location_and_weather_from_the_given_api() {
        let location = serve(r#"{"status":"success","city":"广州","lat":23.1,"lon":113.3}"#);
        assert_eq!(fetch_location_from(&location).unwrap().city, "广州");
        let weather = serve(
            r#"{"current":{"temperature_2m":20.0,"relative_humidity_2m":80,"weather_code":61},"daily":{"temperature_2m_max":[25.0],"temperature_2m_min":[18.0],"precipitation_probability_max":[70]}}"#,
        );
        let fetched = fetch_weather_from(&weather).unwrap();
        assert_eq!(
            (fetched.temp, fetched.code, fetched.rain_chance),
            (20.0, 61, 70)
        );
    }

    #[test]
    fn fetch_reports_unreachable_and_broken_answers() {
        let err = fetch_location_from("http://127.0.0.1:9/").unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
        let err = fetch_weather_from(&serve("garbage")).unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
    }

    #[test]
    fn weather_url_carries_the_coordinates() {
        let url = weather_url(39.9, 116.4);
        assert!(
            url.starts_with(
                "https://api.open-meteo.com/v1/forecast?latitude=39.9&longitude=116.4&"
            ),
            "{url}"
        );
        for part in [
            "current=temperature_2m",
            "weather_code",
            "daily=temperature_2m_max",
            "precipitation_probability_max",
            "timezone=auto",
            "forecast_days=1",
        ] {
            assert!(url.contains(part), "{url} 缺少 {part}");
        }
    }

    #[test]
    fn weather_codes_map_to_words() {
        assert_eq!(wmo_text(0), "晴");
        assert_eq!(wmo_text(2), "多云");
        assert_eq!(wmo_text(3), "阴");
        assert_eq!(wmo_text(48), "雾");
        assert_eq!(wmo_text(55), "毛毛雨");
        assert_eq!(wmo_text(65), "雨");
        assert_eq!(wmo_text(77), "雪");
        assert_eq!(wmo_text(82), "阵雨");
        assert_eq!(wmo_text(86), "阵雪");
        assert_eq!(wmo_text(99), "雷暴");
        for unknown in [4, 10, 30, 100, u32::MAX] {
            assert_eq!(wmo_text(unknown), "多变天气");
        }
    }

    #[test]
    fn weather_is_parsed_from_the_api_shape() {
        let weather = parse_weather(&sample().to_string()).unwrap();
        assert_eq!(
            weather,
            Weather {
                temp: -4.5,
                humidity: 31,
                code: 0,
                t_max: -0.9,
                t_min: -9.3,
                rain_chance: 0,
            }
        );
    }

    #[test]
    fn incomplete_weather_is_an_error() {
        let mut no_current = sample();
        no_current.as_object_mut().unwrap().remove("current");
        let mut empty_daily = sample();
        empty_daily["daily"]["temperature_2m_max"] = json!([]);
        let mut wrong_type = sample();
        wrong_type["current"]["temperature_2m"] = json!("cold");
        let mut inverted = sample();
        inverted["daily"]["temperature_2m_min"] = json!([5.0]);
        for body in [
            no_current.to_string(),
            empty_daily.to_string(),
            wrong_type.to_string(),
            inverted.to_string(),
            "<html>".to_string(),
        ] {
            assert!(
                matches!(parse_weather(&body), Err(Error::Transport(_))),
                "{body} 不该被当成天气"
            );
        }
    }

    #[test]
    fn location_is_parsed_and_validated() {
        let body = json!({"status": "success", "city": "北京", "lat": 39.9, "lon": 116.4});
        assert_eq!(
            parse_location(&body.to_string()).unwrap(),
            Location {
                city: "北京".to_string(),
                lat: 39.9,
                lon: 116.4,
            }
        );
        for bad in [
            json!({"status": "fail", "city": "北京", "lat": 39.9, "lon": 116.4}),
            json!({"status": "success", "city": "", "lat": 39.9, "lon": 116.4}),
            json!({"status": "success", "city": "北京", "lon": 116.4}),
            json!({"status": "success", "city": "北京", "lat": "39.9", "lon": 116.4}),
            json!([]),
        ] {
            assert!(
                matches!(parse_location(&bad.to_string()), Err(Error::Transport(_))),
                "{bad} 不该被当成位置"
            );
        }
    }

    #[test]
    fn location_from_config_needs_both_coordinates() {
        let fixed = location_from_config(Some(1.5), Some(2.5), Some("海口".to_string()));
        assert_eq!(fixed.as_ref().map(|l| l.city.as_str()), Some("海口"));
        assert_eq!(fixed.map(|l| (l.lat, l.lon)), Some((1.5, 2.5)));
        // 没写城市名时用通用说法
        assert_eq!(
            location_from_config(Some(1.5), Some(2.5), None).map(|l| l.city),
            Some("你所在的地方".to_string())
        );
        assert_eq!(location_from_config(Some(1.5), None, None), None);
        assert_eq!(location_from_config(None, Some(2.5), None), None);
    }

    #[test]
    fn report_reads_like_a_sentence_with_attribution() {
        let weather = Weather {
            temp: -4.5,
            humidity: 31,
            code: 0,
            t_max: -0.9,
            t_min: -9.3,
            rain_chance: 0,
        };
        let text = report(&weather, "北京");
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("北京现在晴，-4.5°C，湿度 31%，降水概率 0%。今天 -9.3 ~ -0.9°C。")
        );
        assert_eq!(lines.next(), Some(ATTRIBUTION));
        assert_eq!(lines.next(), None);
        let rainy = Weather {
            code: 63,
            ..weather
        };
        assert!(report(&rainy, "上海").starts_with("上海现在雨，"));
    }
}
