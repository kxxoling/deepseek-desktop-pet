//! 讲解吃掉的文件：宠物吃下一个文本文件后，把里面的内容交给 AI，在对话窗口里用几句话讲讲它写了什么。
//! 只处理能按 UTF-8 读通的文本；图片、程序这类二进制文件照旧只计数不讲解。默认关闭。
//! 文件内容会发到 AI 接口，所以只取开头的一部分，并且由 config `explain_dropped_files` 明确打开才做。

use crate::http::{self, Error};

/// 最多读文件开头的多少字节
pub const MAX_BYTES: usize = 256 * 1024;
/// 最多交给模型多少个字
pub const MAX_CHARS: usize = 4000;
/// 让模型讲解的指令
pub const EXPLAIN_PROMPT: &str =
    "用三四句话讲讲下面这个文件写了什么，像朋友随口介绍那样，不要列要点。";
/// 讲解要等多久
pub const EXPLAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// 开关的 config 键
pub const ENABLED_KEY: &str = "explain_dropped_files";

/// 从文件字节里取出要交给模型的文字：不是 UTF-8 文本、或者一个字都没有时返回 `None`。
/// 太长的只取开头，末尾注明已截断
pub fn extract_text(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(MAX_BYTES)];
    // 截断处可能正好切在一个多字节字符中间，把末尾不完整的那几个字节去掉
    let cut = if head.len() < bytes.len() {
        let mut end = head.len();
        while end > 0 && std::str::from_utf8(&head[..end]).is_err() {
            end -= 1;
        }
        end
    } else {
        head.len()
    };
    let text = std::str::from_utf8(&head[..cut]).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if text.chars().count() <= MAX_CHARS && cut == bytes.len() {
        return Some(trimmed.to_string());
    }
    let taken: String = text.chars().take(MAX_CHARS).collect();
    Some(format!("{taken}\n……（文件较长，只读了开头一部分）"))
}

/// 发给模型的那段话：指令、文件名和内容
pub fn prompt_for(file_name: &str, text: &str) -> String {
    format!("{EXPLAIN_PROMPT}\n\n文件名：{file_name}\n\n{text}")
}

/// 不开流式、只问一次的请求正文
pub fn request_body(model: &str, system_prompt: &str, prompt: &str) -> String {
    serde_json::json!({
        "model": model,
        "stream": false,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": prompt }
        ]
    })
    .to_string()
}

/// 从一次普通回复的 JSON 里读出回答；读不出来算传输错误
pub fn parse_reply(body: &str) -> Result<String, Error> {
    let value = http::parse_json(body)?;
    value
        .pointer("/choices/0/message/content")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::Transport("回复里没有可读的内容".to_string()))
}

/// 发出讲解请求，`endpoint` 做成参数便于测试
pub fn ask(endpoint: &str, key: &str, body: &str) -> Result<String, Error> {
    let headers = [
        (
            "Authorization".to_string(),
            format!("Bearer {}", key.trim()),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    let response = http::post_json_with_timeout(endpoint, &headers, body, EXPLAIN_TIMEOUT)?;
    parse_reply(&response.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_files_are_passed_through_and_trimmed() {
        assert_eq!(extract_text(b"hello"), Some("hello".to_string()));
        assert_eq!(
            extract_text("  你好，世界 \n".as_bytes()),
            Some("你好，世界".to_string())
        );
    }

    #[test]
    fn binary_and_empty_files_are_skipped() {
        assert_eq!(extract_text(b""), None);
        assert_eq!(extract_text(b"   \n\t "), None);
        // PNG 与可执行文件的开头都不是合法的 UTF-8
        assert_eq!(extract_text(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A]), None);
        assert_eq!(extract_text(&[0xCF, 0xFA, 0xED, 0xFE, 0x00, 0x01]), None);
        assert_eq!(extract_text(&[0xFF, 0xFE, b'a', 0]), None);
    }

    #[test]
    fn long_text_is_cut_on_a_character_boundary_with_a_note() {
        let long: String = "字".repeat(MAX_CHARS + 500);
        let out = extract_text(long.as_bytes()).unwrap();
        assert!(out.ends_with("\n……（文件较长，只读了开头一部分）"));
        assert_eq!(
            out.chars().count(),
            MAX_CHARS + "\n……（文件较长，只读了开头一部分）".chars().count()
        );
        // 刚好不超长的原样返回
        let exact: String = "字".repeat(MAX_CHARS);
        assert_eq!(extract_text(exact.as_bytes()), Some(exact));
    }

    #[test]
    fn byte_cap_cuts_between_characters() {
        let long: String = "a".repeat(MAX_BYTES + 10);
        let out = extract_text(long.as_bytes()).unwrap();
        assert!(out.starts_with(&"a".repeat(100)));
        assert!(out.contains("只读了开头一部分"));
        assert!(out.chars().count() <= MAX_CHARS + 20);
        // 多字节字符的文件在字节上限处不会切出半个字
        let cjk: String = "汉字".repeat(MAX_BYTES / 3 + 100);
        let out = extract_text(cjk.as_bytes()).unwrap();
        assert!(out.contains("只读了开头一部分"));
        assert!(
            out.chars()
                .all(|c| c == '汉' || c == '字' || !"汉字".contains(c))
        );
    }

    #[test]
    fn prompt_and_request_body_carry_the_file() {
        let prompt = prompt_for("笔记.txt", "今天下雨");
        assert!(prompt.starts_with(EXPLAIN_PROMPT));
        assert!(prompt.contains("文件名：笔记.txt"));
        assert!(prompt.ends_with("今天下雨"));
        let body: serde_json::Value =
            serde_json::from_str(&request_body("m", "提示词", &prompt)).unwrap();
        assert_eq!(body["stream"], serde_json::json!(false));
        assert_eq!(body["model"], serde_json::json!("m"));
        assert_eq!(body["messages"][0]["role"], serde_json::json!("system"));
        assert_eq!(body["messages"][1]["content"], serde_json::json!(prompt));
    }

    #[test]
    fn reply_is_read_from_the_message() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"这是一个记事本。"}}]}"#;
        assert_eq!(parse_reply(body).unwrap(), "这是一个记事本。");
        for bad in [
            r#"{"choices":[{"message":{"content":"   "}}]}"#,
            r#"{"choices":[{"delta":{"content":"流式的形状不对"}}]}"#,
            r#"{"choices":[]}"#,
            r#"{"error":{"message":"bad key"}}"#,
            "not json",
        ] {
            assert!(
                matches!(parse_reply(bad), Err(Error::Transport(_))),
                "{bad}"
            );
        }
    }

    /// 起一个本地服务回一段内容，返回它的地址
    fn serve(body: &'static str, status: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let stream: &'static mut std::net::TcpStream = Box::leak(Box::new(stream));
            let mut text = Vec::new();
            let mut chunk = [0u8; 4096];
            // 请求头读完后还要把正文读完，长度取自 Content-Length
            loop {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                text.extend_from_slice(&chunk[..n]);
                if let Some(head_end) = text.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&text[..head_end]).to_ascii_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse().unwrap_or(0));
                    if text.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        });
        url
    }

    #[test]
    fn ask_returns_the_explanation_or_the_failure() {
        let ok = serve(
            r#"{"choices":[{"message":{"content":"讲的是天气。"}}]}"#,
            "200 OK",
        );
        assert_eq!(ask(&ok, " sk-1 ", "{}").unwrap(), "讲的是天气。");
        let rejected = serve(
            r#"{"error":{"message":"no balance"}}"#,
            "402 Payment Required",
        );
        assert_eq!(
            ask(&rejected, "sk-1", "{}").unwrap_err(),
            Error::Status(402)
        );
        let empty = serve(r#"{"choices":[]}"#, "200 OK");
        assert!(matches!(
            ask(&empty, "sk-1", "{}"),
            Err(Error::Transport(_))
        ));
    }
}
