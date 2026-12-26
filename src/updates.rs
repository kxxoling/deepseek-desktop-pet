//! 更新检查：向 GitHub Releases 查最新版本，比当前运行的版本新就用气泡说一声。
//! 启动后查一次，之后每隔几小时再查；手动「检查更新」立即查。查不到（没网、被墙、接口限流）只记日志，不打扰。
//! 预发布版和草稿不在「最新版本」接口的返回里，所以只会提示正式版。

use crate::http::{self, Error};

/// GitHub 的「最新正式版」接口
pub const RELEASES_API: &str =
    "https://api.github.com/repos/kxxoling/deepseek-desktop-pet/releases/latest";
/// 自动检查的间隔（秒）
pub const CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;
/// 发现新版本时气泡停留的秒数
pub const NOTICE_SECS: f64 = 15.0;

/// 当前运行的版本，如 0.3.1
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GitHub 接口要的请求头：不带头会被拒
pub const API_HEADERS: &[(&str, &str)] = &[
    ("Accept", "application/vnd.github+json"),
    ("User-Agent", "ds-pet"),
];

/// 最新版本的信息
#[derive(Clone, Debug, PartialEq)]
pub struct Latest {
    /// 版本标签，如 v0.4.0
    pub tag: String,
    /// 发布页地址
    pub url: String,
}

/// 去掉版本号前面的 `v`，前后的空白一并去掉
pub fn strip_v(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix('v').unwrap_or(tag)
}

/// 把版本号拆成数字：`1.2.3` 是 [1, 2, 3]。不认识的片段当成 0，`1.2.3-beta` 与 `1.2.3` 算同一个版本
fn parts(version: &str) -> Vec<u64> {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    core.split('.')
        .map(|p| p.trim().parse().unwrap_or(0))
        .collect()
}

/// `remote` 是否比 `current` 新。位数不同的按位补零比较，所以 0.4 比 0.3.9 新
pub fn is_newer(remote: &str, current: &str) -> bool {
    let (remote, current) = (parts(strip_v(remote)), parts(strip_v(current)));
    let width = remote.len().max(current.len());
    for i in 0..width {
        let (r, c) = (
            remote.get(i).copied().unwrap_or(0),
            current.get(i).copied().unwrap_or(0),
        );
        if r != c {
            return r > c;
        }
    }
    false
}

/// 从接口返回的 JSON 里读出版本标签和发布页地址；缺字段的响应算传输错误
pub fn parse_latest(body: &str) -> Result<Latest, Error> {
    let value = http::parse_json(body)?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| Error::Transport(format!("发布信息里缺少 {name}")))
    };
    Ok(Latest {
        tag: field("tag_name")?,
        url: field("html_url")?,
    })
}

/// 请求「最新版本」接口。地址做成参数，测试可以指向本地服务
pub fn fetch_from(api: &str) -> Result<Latest, Error> {
    let headers: [(String, String); API_HEADERS.len()] =
        std::array::from_fn(|i| (API_HEADERS[i].0.to_string(), API_HEADERS[i].1.to_string()));
    let response = http::get(api, &headers)?;
    parse_latest(&response.body)
}

/// 要不要为这个版本提示：比当前新，而且不是用户已经选了不再提示的那个版本
pub fn should_announce(tag: &str, current: &str, dismissed: Option<&str>) -> bool {
    is_newer(tag, current) && dismissed != Some(strip_v(tag))
}

/// 发现新版本时气泡里的话
pub fn notice(latest: &Latest) -> String {
    let tag = strip_v(&latest.tag);
    format!("发现新版本 v{tag}！右键菜单里点「检查更新」就能打开下载页。")
}

/// 已经是最新时气泡里的话
pub fn up_to_date(current: &str) -> String {
    format!("已经是最新版本 v{}。", strip_v(current))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};

    #[test]
    fn strip_v_removes_prefix_and_space() {
        assert_eq!(strip_v("v0.4.0"), "0.4.0");
        assert_eq!(strip_v(" 0.4.0 "), "0.4.0");
        assert_eq!(strip_v("vv"), "v");
        assert_eq!(strip_v(""), "");
    }

    #[test]
    fn newer_versions_compare_by_numbers() {
        assert!(is_newer("v0.4.0", "0.3.1"));
        assert!(is_newer("0.3.10", "v0.3.9"));
        assert!(is_newer("0.4", "0.3.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.3.1", "0.3.1"));
        assert!(!is_newer("v0.3.1", "v0.3.1"));
        assert!(!is_newer("0.3.0", "0.3.1"));
        assert!(!is_newer("0.3", "0.3.1"));
        // 同一个版本的后缀不参与比较
        assert!(!is_newer("0.3.1-beta", "0.3.1"));
        // 不认识的片段当成 0
        assert!(is_newer("0.4.x", "0.3.9"));
        assert!(!is_newer("x", "0"));
    }

    #[test]
    fn latest_is_parsed_from_release_json() {
        let body = json!({
            "tag_name": "v0.4.0",
            "html_url": "https://github.com/kxxoling/deepseek-desktop-pet/releases/tag/v0.4.0",
            "prerelease": false
        });
        assert_eq!(
            parse_latest(&body.to_string()).unwrap(),
            Latest {
                tag: "v0.4.0".to_string(),
                url: "https://github.com/kxxoling/deepseek-desktop-pet/releases/tag/v0.4.0"
                    .to_string(),
            }
        );
    }

    #[test]
    fn incomplete_or_broken_release_json_is_an_error() {
        for body in [
            json!({ "html_url": "https://example.com" }).to_string(),
            json!({ "tag_name": "v0.4.0" }).to_string(),
            json!({ "tag_name": "", "html_url": "https://example.com" }).to_string(),
            json!({ "tag_name": 7, "html_url": "https://example.com" }).to_string(),
            json!({ "message": "API rate limit exceeded" }).to_string(),
            "<html>".to_string(),
        ] {
            assert!(
                matches!(parse_latest(&body), Err(Error::Transport(_))),
                "{body} 不该被当成发布信息"
            );
        }
        assert!(parse_latest("{}").is_err());
    }

    /// 起一个本地服务回一段 JSON，返回它的地址
    fn serve_json(body: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/latest", listener.local_addr().unwrap());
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
    fn fetch_reads_the_latest_release() {
        let url = serve_json(r#"{"tag_name":"v9.9.9","html_url":"https://example.com/v9.9.9"}"#);
        let latest = fetch_from(&url).unwrap();
        assert_eq!(latest.tag, "v9.9.9");
        assert_eq!(latest.url, "https://example.com/v9.9.9");
    }

    #[test]
    fn fetch_reports_broken_answers() {
        let url = serve_json("not json");
        assert!(matches!(fetch_from(&url), Err(Error::Transport(_))));
        let err = fetch_from("http://127.0.0.1:9/latest").unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
    }

    #[test]
    fn announce_only_newer_and_not_dismissed_versions() {
        assert!(should_announce("v0.4.0", "0.3.1", None));
        assert!(!should_announce("v0.3.1", "0.3.1", None));
        assert!(!should_announce("v0.2.0", "0.3.1", None));
        // 用户对 0.4.0 选了不再提示
        assert!(!should_announce("v0.4.0", "0.3.1", Some("0.4.0")));
        // 不影响之后的版本
        assert!(should_announce("v0.4.1", "0.3.1", Some("0.4.0")));
        // 配置里存了空串等于没关过任何版本的提示
        assert!(should_announce("v0.4.0", "0.3.1", Some("")));
    }

    #[test]
    fn messages_name_the_version() {
        let latest = Latest {
            tag: "v0.4.0".to_string(),
            url: String::new(),
        };
        assert_eq!(
            notice(&latest),
            "发现新版本 v0.4.0！右键菜单里点「检查更新」就能打开下载页。"
        );
        assert_eq!(up_to_date("0.3.1"), "已经是最新版本 v0.3.1。");
        assert_eq!(up_to_date("v0.3.1"), "已经是最新版本 v0.3.1。");
    }
}
