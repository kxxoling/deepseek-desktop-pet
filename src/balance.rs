//! `DeepSeek` 余额：用 `API Key` 查账户余额，宠物用气泡报出金额，并按余额多少播一段对应的动画。
//! 余额动画的素材按余额分了六档，片名就写着档位（分文不剩、袋空如洗……）；这里按余额定档，币种优先取人民币。
//! 查不到（没设 key、没网、key 不对）只记日志，手动查的时候才提示。

use crate::http::{self, Error};

/// 余额接口
pub const BALANCE_API: &str = "https://api.deepseek.com/user/balance";
/// 优先看人民币余额
pub const PREFERRED_CURRENCY: &str = "CNY";
/// 自动刷新的默认间隔（分钟）；config `balance_refresh_minutes` 设成 0 就不自动查
pub const DEFAULT_REFRESH_MINUTES: i64 = 30;
/// 余额气泡停留的秒数
pub const BALANCE_SECS: f64 = 8.0;

/// 余额低于 `below` 时播对应的一段（最后一档不限上限）
const CLIPS: &[(f64, &str)] = &[
    (0.01, "events/balance/余额-分文不剩"),
    (10.0, "events/balance/余额-袋空如洗"),
    (50.0, "events/balance/余额-数金皱眉"),
    (200.0, "events/balance/余额-钱袋如常"),
    (500.0, "events/balance/余额-金袋叮当"),
    (f64::INFINITY, "events/balance/余额-钱袋满溢"),
];
/// 请求头：Bearer 鉴权
pub fn headers(key: &str) -> [(String, String); 2] {
    [
        (
            "Authorization".to_string(),
            format!("Bearer {}", key.trim()),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ]
}

/// 从接口的 JSON 里读出余额。接口明说账户不可用时返回 `Ok(None)`；
/// 有人民币条目就取人民币，没有就取最多的那条，多条同币种时也取最多的
pub fn parse_balance(body: &str) -> Result<Option<f64>, Error> {
    let value = http::parse_json(body)?;
    // 只有接口明说账户不可用才算没有余额；字段缺失多半是报错响应，不能当成「余额为零」
    match value
        .get("is_available")
        .and_then(serde_json::Value::as_bool)
    {
        Some(true) => {}
        Some(false) => return Ok(None),
        None => return Err(Error::Transport("余额信息里缺少 is_available".to_string())),
    }
    let infos = value
        .get("balance_infos")
        .and_then(|v| v.as_array())
        .ok_or_else(|| Error::Transport("余额信息里缺少 balance_infos".to_string()))?;
    let entries: Vec<(String, f64)> = infos
        .iter()
        .filter_map(|info| {
            let currency = info.get("currency")?.as_str()?.to_string();
            let total = info.get("total_balance")?.as_str()?.parse().ok()?;
            Some((currency, total))
        })
        .collect();
    if entries.is_empty() {
        return Err(Error::Transport("余额信息里没有能读的条目".to_string()));
    }
    let pick = |currency: &str| {
        entries
            .iter()
            .filter(|(c, _)| c == currency)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let (_, total) = pick(PREFERRED_CURRENCY)
        .or_else(|| entries.iter().max_by(|a, b| a.1.total_cmp(&b.1)))
        .unwrap();
    Ok(Some(*total))
}

/// 这个余额该播哪段动画，返回片段的完整标识，如 `events/balance/余额-分文不剩`
pub fn clip_for(balance: f64) -> &'static str {
    CLIPS
        .iter()
        .find(|(below, _)| balance < *below)
        .map_or(CLIPS[CLIPS.len() - 1].1, |(_, clip)| *clip)
}

/// 气泡里报余额的话
pub fn line(balance: f64) -> String {
    format!("DeepSeek 余额：¥{balance:.2}")
}

/// 查余额，`api` 做成参数便于测试
pub fn fetch_from(api: &str, key: &str) -> Result<Option<f64>, Error> {
    parse_balance(&http::get(api, &headers(key))?.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(entries: &serde_json::Value, available: bool) -> String {
        serde_json::json!({ "is_available": available, "balance_infos": entries }).to_string()
    }

    #[test]
    fn balance_prefers_cny_then_any_entry() {
        let cny = serde_json::json!([{"currency": "CNY", "total_balance": "110.50", "granted_balance": "10.50", "topped_up_balance": "100.00"}]);
        assert_eq!(parse_balance(&body(&cny, true)).unwrap(), Some(110.50));
        // 美元在前也取人民币
        let both = serde_json::json!([{"currency": "USD", "total_balance": "3.00"}, {"currency": "CNY", "total_balance": "7.00"}]);
        assert_eq!(parse_balance(&body(&both, true)).unwrap(), Some(7.00));
        // 没有人民币就取最大的那条
        let usd = serde_json::json!([{"currency": "USD", "total_balance": "1.00"}, {"currency": "EUR", "total_balance": "9.00"}]);
        assert_eq!(parse_balance(&body(&usd, true)).unwrap(), Some(9.00));
        // 两条人民币取有余额的那条
        let two = serde_json::json!([{"currency": "CNY", "total_balance": "0.00"}, {"currency": "CNY", "total_balance": "4.00"}]);
        assert_eq!(parse_balance(&body(&two, true)).unwrap(), Some(4.00));
    }

    #[test]
    fn unavailable_account_means_no_balance() {
        let entries = serde_json::json!([{"currency": "CNY", "total_balance": "0.00"}]);
        assert_eq!(parse_balance(&body(&entries, false)).unwrap(), None);
    }

    #[test]
    fn broken_answers_are_errors() {
        let empty = serde_json::json!([]);
        let no_total = serde_json::json!([{"currency": "CNY"}]);
        let not_a_number = serde_json::json!([{"currency": "CNY", "total_balance": "很多"}]);
        let good = serde_json::json!([{"currency": "CNY", "total_balance": "1.00"}]);
        for bad in [
            body(&empty, true),
            body(&no_total, true),
            body(&not_a_number, true),
            r#"{"is_available": true}"#.to_string(),
            r#"{"is_available": true, "balance_infos": "x"}"#.to_string(),
            "<html>".to_string(),
            // key 不对时接口回的就是这种
            r#"{"error":{"message":"Authentication Fails"}}"#.to_string(),
        ] {
            assert!(
                matches!(parse_balance(&bad), Err(Error::Transport(_))),
                "{bad} 不该被当成余额"
            );
        }
        // 结构完整的响应仍然可读
        assert_eq!(parse_balance(&body(&good, true)).unwrap(), Some(1.0));
    }

    #[test]
    fn clips_follow_balance_tiers() {
        assert_eq!(clip_for(0.0), "events/balance/余额-分文不剩");
        assert_eq!(clip_for(0.009), "events/balance/余额-分文不剩");
        assert_eq!(clip_for(0.01), "events/balance/余额-袋空如洗");
        assert_eq!(clip_for(9.99), "events/balance/余额-袋空如洗");
        assert_eq!(clip_for(10.0), "events/balance/余额-数金皱眉");
        assert_eq!(clip_for(49.99), "events/balance/余额-数金皱眉");
        assert_eq!(clip_for(50.0), "events/balance/余额-钱袋如常");
        assert_eq!(clip_for(199.99), "events/balance/余额-钱袋如常");
        assert_eq!(clip_for(200.0), "events/balance/余额-金袋叮当");
        assert_eq!(clip_for(499.99), "events/balance/余额-金袋叮当");
        assert_eq!(clip_for(500.0), "events/balance/余额-钱袋满溢");
        assert_eq!(clip_for(f64::MAX), "events/balance/余额-钱袋满溢");
    }

    #[test]
    fn headers_and_line_are_formatted() {
        let headers = headers("  sk-abc ");
        assert_eq!(
            headers[0],
            ("Authorization".to_string(), "Bearer sk-abc".to_string())
        );
        assert_eq!(headers[1].0, "Accept");
        assert_eq!(line(110.5), "DeepSeek 余额：¥110.50");
        assert_eq!(line(0.0), "DeepSeek 余额：¥0.00");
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
    fn fetch_reads_balance_from_the_given_api() {
        let url = serve(
            r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"12.34"}]}"#,
        );
        assert_eq!(fetch_from(&url, "sk-test").unwrap(), Some(12.34));
        let err = fetch_from(&serve("nope"), "sk-test").unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
    }
}
