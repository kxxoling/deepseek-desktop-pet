//! HTTP 客户端：联网功能的统一出口（更新检查、天气、余额、AI 都走这里）。
//! 同步、短超时、全部直连——不读环境变量里的代理，也不读系统代理，网络该通不通时如实报错，不替用户绕路。
//! 测试用本地起的服务验证，不访问外网。

// 更新检查、天气、余额等联网功能陆续接入，在此之前这里的接口还没有调用方
#![allow(dead_code)]

use std::io::BufRead;
use std::time::Duration;

use ureq::Agent;

/// 一次请求的默认总时限（连接、发送、读取合计）
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// 流式请求没有总时限（回复可能很长），只限制建连和等第一个字节
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(60);

/// 请求头
pub type Headers = [(String, String)];

/// 请求成功返回的状态码和正文
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// 请求失败的原因
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// 连不上、超时、连接被断开这类传输层的问题，带底层错误的文字
    Transport(String),
    /// 服务器回了错误的状态码（4xx、5xx）
    Status(u16),
    /// 服务器回了错误的状态码，并且把正文带回来了，供调用方从中读出原因（流式请求用）
    Rejected { status: u16, body: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Transport(msg) => write!(f, "网络请求失败：{msg}"),
            Error::Status(code) => write!(f, "服务器返回 {code}"),
            Error::Rejected { status, .. } => write!(f, "服务器返回 {status}"),
        }
    }
}

/// 建一个不走代理的客户端：`proxy(None)` 显式关掉代理，环境变量里的 `HTTP_PROXY` 等一概不认。
/// `timeout` 是整个请求的总时限；`None` 表示不限总时长（流式请求用），只限制建连和等第一个字节
fn agent(timeout: Option<Duration>) -> Agent {
    let config = Agent::config_builder()
        .proxy(None)
        .timeout_global(timeout)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(FIRST_BYTE_TIMEOUT))
        .build();
    config.into()
}

/// 发一个 GET 请求。2xx 返回正文，其他状态码算 `Error::Status`
pub fn get_with_timeout(
    url: &str,
    headers: &Headers,
    timeout: Duration,
) -> Result<Response, Error> {
    let agent = agent(Some(timeout));
    let mut request = agent.get(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let mut response = match request.call() {
        Ok(r) => r,
        // ureq 把 4xx/5xx 也放在 Error 里返回，状态码能取到就归为 Status
        Err(ureq::Error::StatusCode(code)) => return Err(Error::Status(code)),
        Err(e) => return Err(Error::Transport(e.to_string())),
    };
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::Transport(e.to_string()))?;
    Ok(Response {
        status: response.status().as_u16(),
        body,
    })
}

/// 发一个 GET 请求，时限用默认值
pub fn get(url: &str, headers: &Headers) -> Result<Response, Error> {
    get_with_timeout(url, headers, DEFAULT_TIMEOUT)
}

/// 发一个带 JSON 正文的 POST 请求，供 AI 接口使用
pub fn post_json_with_timeout(
    url: &str,
    headers: &Headers,
    body: &str,
    timeout: Duration,
) -> Result<Response, Error> {
    let agent = agent(Some(timeout));
    let mut request = agent.post(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let mut response = match request
        .content_type("application/json")
        .send(body.as_bytes())
    {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => return Err(Error::Status(code)),
        Err(e) => return Err(Error::Transport(e.to_string())),
    };
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::Transport(e.to_string()))?;
    Ok(Response {
        status: response.status().as_u16(),
        body: text,
    })
}

/// 发一个带 JSON 正文的 POST，响应一到一行就交给 `on_line`（流式接口用）。
/// 不限总时长；非 2xx 时把正文带在错误里返回
pub fn post_json_stream(
    url: &str,
    headers: &Headers,
    body: &str,
    on_line: &mut dyn FnMut(&str),
) -> Result<u16, Error> {
    let agent = agent(None);
    // 错误状态码不自动变成错误：这里要把正文带回去，让调用方从中读出原因
    let mut request = agent.post(url).config().http_status_as_error(false).build();
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let mut response = match request
        .content_type("application/json")
        .send(body.as_bytes())
    {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => return Err(Error::Status(code)),
        Err(e) => return Err(Error::Transport(e.to_string())),
    };
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let body = response.body_mut().read_to_string().unwrap_or_default();
        return Err(Error::Rejected { status, body });
    }
    let mut reader = std::io::BufReader::new(response.body_mut().as_reader());
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| Error::Transport(e.to_string()))?;
        if read == 0 {
            break;
        }
        on_line(&line);
    }
    Ok(status)
}

/// 把响应正文当成 JSON 解析；不是合法 JSON 时报 `Transport`，说明服务器回了意料之外的东西
pub fn parse_json(body: &str) -> Result<serde_json::Value, Error> {
    serde_json::from_str(body).map_err(|e| Error::Transport(format!("响应不是合法的 JSON：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc;

    /// 测试里起的本地服务：在随机端口上接一个连接，把收到的请求原文交出来，并按 `reply` 回一段话
    struct MockServer {
        url: String,
        request: mpsc::Receiver<String>,
    }

    /// 起一个本地服务。`reply` 是完整的响应原文；`hang` 为真时收下请求后什么都不回，直到进程结束
    fn serve(reply: &'static str, hang: bool) -> MockServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (tx, request) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            // 连接交给进程一直持有：`hang` 时它必须保持打开，客户端才会等到超时
            let stream: &'static mut std::net::TcpStream = Box::leak(Box::new(stream));
            let mut text = Vec::new();
            let mut chunk = [0u8; 1024];
            // 把请求头读到空行为止；正文这里用不到
            while !text.windows(HEADER_END.len()).any(|w| w == HEADER_END) {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                text.extend_from_slice(&chunk[..n]);
            }
            let _ = tx.send(String::from_utf8_lossy(&text).into_owned());
            if !hang {
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
        });
        MockServer { url, request }
    }

    /// 请求头结束的空行
    const HEADER_END: &[u8] = b"\r\n\r\n";
    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const TOO_MANY: u16 = 429;
    const RATE_LIMITED: &str = "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n";

    fn headers() -> [(String, String); 1] {
        [("X-Test".to_string(), "1".to_string())]
    }

    #[test]
    fn get_returns_status_and_body_and_sends_headers() {
        let server = serve(OK, false);
        let response = get(&server.url, &headers()).unwrap();
        assert_eq!(
            response,
            Response {
                status: 200,
                body: "hello".to_string(),
            }
        );
        let request = server.request.recv().unwrap();
        assert!(request.starts_with("GET / HTTP/1.1"), "{request}");
        assert!(
            request.to_ascii_lowercase().contains("x-test: 1"),
            "{request}"
        );
    }

    #[test]
    fn error_status_is_reported_with_its_code() {
        let server = serve(NOT_FOUND, false);
        assert_eq!(get(&server.url, &[]).unwrap_err(), Error::Status(404));
        let server = serve(RATE_LIMITED, false);
        assert_eq!(get(&server.url, &[]).unwrap_err(), Error::Status(TOO_MANY));
    }

    #[test]
    fn connection_dropped_and_timeout_are_transport_errors() {
        // 连上就关，什么都没回
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let _ = listener.accept().unwrap();
        });
        let err = get_with_timeout(&url, &[], Duration::from_secs(5)).unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");

        // 收下请求后一直不回，客户端按自己给的时限放弃
        let server = serve("", true);
        let started = std::time::Instant::now();
        let err = get_with_timeout(&server.url, &[], Duration::from_millis(300)).unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "超时没有生效");
    }

    #[test]
    fn unresolvable_host_is_a_transport_error() {
        let err = get("http://no-such-host.invalid/", &[]).unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
    }

    #[test]
    fn proxy_environment_is_ignored() {
        let _guard = crate::config::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 指向一个没人监听的端口，客户端要是走了代理就连不上
        unsafe {
            for name in [
                "HTTP_PROXY",
                "http_proxy",
                "HTTPS_PROXY",
                "https_proxy",
                "ALL_PROXY",
                "all_proxy",
            ] {
                std::env::set_var(name, "http://127.0.0.1:9");
            }
        }
        let server = serve(OK, false);
        let result = get(&server.url, &[]);
        unsafe {
            for name in [
                "HTTP_PROXY",
                "http_proxy",
                "HTTPS_PROXY",
                "https_proxy",
                "ALL_PROXY",
                "all_proxy",
            ] {
                std::env::remove_var(name);
            }
        }
        // 本机恰好设了 NO_PROXY 之类的变量时这个用例说明不了问题，这里只断言直连能通
        assert_eq!(result.unwrap().body, "hello");
    }

    #[test]
    fn post_json_sends_body_and_content_type() {
        let server = serve(OK, false);
        let response =
            post_json_with_timeout(&server.url, &[], "{\"a\":1}", Duration::from_secs(5)).unwrap();
        assert_eq!(response.status, 200);
        let request = server.request.recv().unwrap();
        assert!(request.starts_with("POST / HTTP/1.1"), "{request}");
        assert!(
            request.contains("content-type: application/json"),
            "{request}"
        );
    }

    #[test]
    fn post_json_surfaces_error_status() {
        let server = serve(NOT_FOUND, false);
        let err =
            post_json_with_timeout(&server.url, &[], "{}", Duration::from_secs(5)).unwrap_err();
        assert_eq!(err, Error::Status(404));
    }

    #[test]
    fn stream_hands_over_lines_as_they_arrive() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut stream = stream;
            let mut text = Vec::new();
            let mut chunk = [0u8; 1024];
            // 读完请求头和正文
            while !text.ends_with(b"{\"a\":1}") {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                text.extend_from_slice(&chunk[..n]);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: one\n\n");
            let _ = stream.flush();
            let _ = stream.write_all(b"data: two\r\ndata: [DONE]\n\n");
        });
        let mut lines = Vec::new();
        let status = post_json_stream(&url, &[], "{\"a\":1}", &mut |line| {
            lines.push(line.to_string());
        })
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            lines,
            ["data: one\n", "\n", "data: two\r\n", "data: [DONE]\n", "\n"]
        );
    }

    #[test]
    fn stream_reports_error_status_with_body() {
        let server = serve(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"error\":\"bad key\"}",
            false,
        );
        let mut seen = 0;
        let err = post_json_stream(&server.url, &[], "{}", &mut |_| seen += 1).unwrap_err();
        assert_eq!(
            err,
            Error::Rejected {
                status: 401,
                body: "{\"error\":\"bad key\"}".to_string()
            }
        );
        assert_eq!(seen, 0);
        assert_eq!(err.to_string(), "服务器返回 401");
    }

    #[test]
    fn json_is_parsed_or_rejected() {
        assert_eq!(
            parse_json("{\"a\":1}").unwrap(),
            serde_json::json!({"a": 1})
        );
        let err = parse_json("<html>").unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
    }

    #[test]
    fn errors_have_readable_messages() {
        assert_eq!(Error::Status(404).to_string(), "服务器返回 404");
        assert_eq!(
            Error::Transport("断了".to_string()).to_string(),
            "网络请求失败：断了"
        );
    }
}
