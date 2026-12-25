//! Agent 联动：AI Agent 把自己的状态写进一个本地文件，桌宠只读地跟着文件尾部读，状态变了就让宠物说一句、播一段动画。
//! 配合的是任意能往文件里追加一行的 Agent，不需要它为桌宠做什么改造。文件是 JSON Lines，一行一个事件，
//! 事件可以直接给六种状态之一，也可以给事件名由这里归一成状态；不认识的事件名一律忽略。
//! 联动默认关闭，config `agent_link` 里声明了 Agent 之后，在菜单的「Agent 联动」里逐个打开。
//! 纯本地文件，不访问网络，也不往 Agent 那边写任何东西。

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// config 键，值是一个对象：`custom_agents` 声明 Agent，`enabled` 是打开了的 Agent 的 key
pub const KEY: &str = "agent_link";
/// 最多声明多少个 Agent
pub const MAX_AGENTS: usize = 8;
/// 单次最多读多少字节，免得一个突然变大的文件把这一拍拖住
pub const MAX_CHUNK: usize = 64 * 1024;

/// 一个接入了联动的 Agent
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// 唯一标识，小写字母、数字、`-`、`_`
    pub key: String,
    /// 气泡与菜单里显示的名字，没写时用 key
    pub name: String,
    /// 事件文件的路径
    pub path: PathBuf,
}

/// 六种状态
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Thinking,
    Working,
    /// 需要用户去确认或回答
    Attention,
    Error,
    Idle,
    Sleeping,
}

impl State {
    /// 思考与执行这两种状态下 Agent 在忙
    pub fn is_busy(self) -> bool {
        matches!(self, State::Thinking | State::Working)
    }
}

/// 文件里读到的一个事件
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub state: State,
    /// 事件带的工具名，用来说说 Agent 正在用什么
    pub tool: Option<String>,
}

/// 状态变化时宠物要说的话有哪几种
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// 从不忙变成忙
    Started,
    /// 需要用户看一眼
    Attention,
    Error,
    /// 从忙变成不忙
    Finished,
}

/// key 的写法：小写字母或数字开头，之后可以有小写字母、数字、`-`、`_`，最长 32 个字符
pub fn key_is_valid(key: &str) -> bool {
    let bytes = key.as_bytes();
    match bytes.first() {
        Some(b) if b.is_ascii_lowercase() || b.is_ascii_digit() => {}
        _ => return false,
    }
    bytes.len() <= 32
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// 事件名归一成状态；不在表里的返回 `None`
pub fn state_for_event(event: &str) -> Option<State> {
    Some(match event {
        "SessionStart" | "SessionEnd" | "idle" => State::Idle,
        "UserPromptSubmit" | "thinking" => State::Thinking,
        "PreToolUse" | "PostToolUse" | "working" => State::Working,
        "PostToolUseFailure" | "StopFailure" | "error" => State::Error,
        "Stop" | "SubagentStop" | "attention" => State::Attention,
        "sleeping" => State::Sleeping,
        _ => return None,
    })
}

fn state_from_name(name: &str) -> Option<State> {
    // 六种状态的名字都是小写，事件名里带大写的不算状态名
    state_for_event(name).filter(|_| name.bytes().all(|b| !b.is_ascii_uppercase()))
}

/// 解析文件里的一行；不是 JSON 对象、既没有可识别的状态也没有可识别的事件名时返回 `None`。
/// `state` 给的是六种状态的名字，优先于 `event` 给的事件名
pub fn parse_line(line: &str) -> Option<Event> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    let field = |name: &str| value.get(name).and_then(Value::as_str);
    let state = match field("state") {
        Some(name) => state_from_name(name)?,
        None => state_for_event(field("event")?)?,
    };
    Some(Event {
        state,
        tool: field("tool")
            .map(str::trim)
            .filter(|tool| !tool.is_empty())
            .map(str::to_string),
    })
}

/// 从上一个状态到这一个事件，值不值得说一句：只有状态真的变了才说
pub fn notice(previous: Option<State>, event: &Event) -> Option<Notice> {
    if previous == Some(event.state) {
        return None;
    }
    let was_busy = previous.is_some_and(State::is_busy);
    match event.state {
        State::Thinking | State::Working => (!was_busy).then_some(Notice::Started),
        State::Attention => Some(Notice::Attention),
        State::Error => Some(Notice::Error),
        State::Idle | State::Sleeping if was_busy => Some(Notice::Finished),
        State::Idle | State::Sleeping => None,
    }
}

/// 气泡里说的话
pub fn line(agent_name: &str, event: &Event, notice: Notice) -> String {
    match notice {
        Notice::Started => match (&event.state, &event.tool) {
            (State::Working, Some(tool)) => {
                format!("{agent_name} 开始干活了，正在用 {tool}")
            }
            _ => format!("{agent_name} 开始干活了"),
        },
        Notice::Attention => format!("{agent_name} 需要你看一眼"),
        Notice::Error => format!("{agent_name} 好像遇到报错了"),
        Notice::Finished => format!("{agent_name} 干完活啦"),
    }
}

/// 把路径开头的 `~` 换成给定的用户目录；路径不以 `~` 开头、或者没有给用户目录时原样返回
pub fn expand_tilde_in(home: Option<&std::ffi::OsStr>, path: &str) -> PathBuf {
    let Some(rest) = path.strip_prefix('~') else {
        return PathBuf::from(path);
    };
    home.map_or_else(
        || PathBuf::from(path),
        |home| Path::new(home).join(rest.trim_start_matches(['/'])),
    )
}

/// 把路径开头的 `~` 换成当前用户的目录
pub fn expand_tilde(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    expand_tilde_in(home.as_deref(), path)
}

/// 从 config 值里读出声明了的 Agent：key 不合法的、与前面重复的、没有路径的跳过，超过上限的部分不收
pub fn agents_from_value(value: &Value) -> Vec<Agent> {
    let mut agents: Vec<Agent> = Vec::new();
    for entry in value
        .get("custom_agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if agents.len() >= MAX_AGENTS {
            break;
        }
        let text = |name: &str| entry.get(name).and_then(Value::as_str).map(str::trim);
        let (Some(key), Some(path)) = (text("key"), text("path")) else {
            continue;
        };
        if !key_is_valid(key) || path.is_empty() || agents.iter().any(|a| a.key == key) {
            continue;
        }
        agents.push(Agent {
            key: key.to_string(),
            name: text("name")
                .filter(|name| !name.is_empty())
                .unwrap_or(key)
                .to_string(),
            path: expand_tilde(path),
        });
    }
    agents
}

/// 当前 config 里声明了的 Agent
pub fn agents() -> Vec<Agent> {
    crate::config::get(KEY)
        .as_ref()
        .map_or_else(Vec::new, agents_from_value)
}

/// `enabled` 列表里有没有这个 key
pub fn enabled_in(value: &Value, key: &str) -> bool {
    value
        .get("enabled")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(key)))
}

/// 这个 Agent 现在有没有打开
pub fn is_enabled(key: &str) -> bool {
    crate::config::get(KEY)
        .as_ref()
        .is_some_and(|v| enabled_in(v, key))
}

/// 把 config 值里的 `enabled` 列表加上或去掉一个 key，返回新的值；原来的值不是对象就从头建一个
pub fn with_enabled(value: Option<&Value>, key: &str, on: bool) -> Value {
    let mut object = value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let kept: Vec<Value> =
        object
            .get("enabled")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |list| {
                list.iter()
                    .filter(|v| v.as_str() != Some(key))
                    .cloned()
                    .collect()
            });
    let mut list = kept;
    if on {
        list.push(Value::String(key.to_string()));
    }
    object.insert("enabled".to_string(), Value::Array(list));
    Value::Object(object)
}

/// 文件尾部的读取进度：记住读到了哪个字节，没读完的半行留到下一次
#[derive(Debug)]
pub struct Tail {
    offset: u64,
    partial: Vec<u8>,
    /// 还没有对上过这个文件：第一次只记下它现在的长度，之前的内容是历史，不读
    fresh: bool,
}

impl Default for Tail {
    fn default() -> Self {
        Self {
            offset: 0,
            partial: Vec::new(),
            fresh: true,
        }
    }
}

impl Tail {
    /// 读取文件里新追加的内容并解析成事件。文件不存在时返回 `Err`，进度不动，等它出现
    pub fn poll(&mut self, path: &Path) -> std::io::Result<Vec<Event>> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        // 文件比上次读到的位置还短，是被轮转或清空了：当成一个新文件
        if len < self.offset {
            *self = Self::default();
        }
        if self.fresh {
            self.fresh = false;
            self.offset = len;
            return Ok(Vec::new());
        }
        if len == self.offset {
            return Ok(Vec::new());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let wanted = usize::try_from(len - self.offset).unwrap_or(usize::MAX);
        let mut chunk = vec![0u8; wanted.min(MAX_CHUNK)];
        let mut filled = 0;
        while filled < chunk.len() {
            let n = file.read(&mut chunk[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        // 读到的字节都算读过；末尾没换行的那一截留到下一次，与新读到的拼成整行
        self.offset += filled as u64;
        let mut data = std::mem::take(&mut self.partial);
        data.extend_from_slice(&chunk[..filled]);
        let Some(cut) = data.iter().rposition(|&b| b == b'\n') else {
            self.partial = data;
            return Ok(Vec::new());
        };
        let (complete, rest) = data.split_at(cut + 1);
        self.partial = rest.to_vec();
        let text = String::from_utf8_lossy(complete);
        Ok(text.lines().filter_map(parse_line).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(state: State) -> Event {
        Event { state, tool: None }
    }

    fn with_tool(state: State, tool: &str) -> Event {
        Event {
            state,
            tool: Some(tool.to_string()),
        }
    }

    #[test]
    fn lines_are_parsed_from_state_or_event() {
        assert_eq!(
            parse_line(r#"{"state": "working"}"#),
            Some(event(State::Working))
        );
        assert_eq!(
            parse_line(r#"{"state":"attention"}"#),
            Some(event(State::Attention))
        );
        assert_eq!(
            parse_line(r#"{"event":"PreToolUse","tool":"Bash"}"#),
            Some(with_tool(State::Working, "Bash"))
        );
        assert_eq!(
            parse_line(r#" {"ts":1.5,"event":"Stop"} "#),
            Some(event(State::Attention))
        );
        assert_eq!(
            parse_line(r#"{"event":"error"}"#),
            Some(event(State::Error))
        );
        assert_eq!(
            parse_line(r#"{"state":"sleeping"}"#),
            Some(event(State::Sleeping))
        );
        // 显式状态优先于事件名
        assert_eq!(
            parse_line(r#"{"state":"idle","event":"PreToolUse"}"#),
            Some(event(State::Idle))
        );
        // 工具名两端的空白去掉，全是空白时当没有
        assert_eq!(
            parse_line(r#"{"event":"PostToolUse","tool":" edit "}"#),
            Some(with_tool(State::Working, "edit"))
        );
        assert_eq!(
            parse_line(r#"{"event":"PostToolUse","tool":"  "}"#),
            Some(event(State::Working))
        );
        // 首行可以带 BOM
        assert_eq!(
            parse_line("\u{feff}{\"state\": \"idle\"}"),
            Some(event(State::Idle))
        );
        // 每个事件名都归一到协议表里的状态
        for (name, state) in [
            ("SessionStart", State::Idle),
            ("SessionEnd", State::Idle),
            ("UserPromptSubmit", State::Thinking),
            ("PreToolUse", State::Working),
            ("PostToolUse", State::Working),
            ("PostToolUseFailure", State::Error),
            ("StopFailure", State::Error),
            ("Stop", State::Attention),
            ("SubagentStop", State::Attention),
            ("thinking", State::Thinking),
            ("working", State::Working),
            ("attention", State::Attention),
        ] {
            assert_eq!(state_for_event(name), Some(state), "{name}");
        }
    }

    #[test]
    fn unrecognized_lines_are_ignored() {
        for line in [
            "",
            "   ",
            "not json",
            "[1,2]",
            r#"{"state":"running"}"#,
            r#"{"event":"TranscriptAppend"}"#,
            r#"{"state":"PreToolUse"}"#,
            r#"{"state":7}"#,
            r#"{"tool":"bash"}"#,
            "{}",
            r#"{"event":"pretOoluse"}"#,
        ] {
            assert_eq!(parse_line(line), None, "{line}");
        }
        assert_eq!(state_for_event(""), None);
        assert!(State::Thinking.is_busy() && State::Working.is_busy());
        for quiet in [State::Attention, State::Error, State::Idle, State::Sleeping] {
            assert!(!quiet.is_busy());
        }
    }

    #[test]
    fn notices_fire_only_when_the_state_changes() {
        // 从不忙（包括还没收到过事件）变成忙：说开始干活
        assert_eq!(notice(None, &event(State::Thinking)), Some(Notice::Started));
        assert_eq!(notice(None, &event(State::Working)), Some(Notice::Started));
        assert_eq!(
            notice(Some(State::Idle), &event(State::Working)),
            Some(Notice::Started)
        );
        // 一开始就是空闲：什么都不说
        assert_eq!(notice(None, &event(State::Idle)), None);
        assert_eq!(notice(None, &event(State::Sleeping)), None);
        assert_eq!(notice(None, &event(State::Error)), Some(Notice::Error));
        assert_eq!(
            notice(None, &event(State::Attention)),
            Some(Notice::Attention)
        );
        // 同一种状态重复、忙换忙、闲换闲：都不说
        assert_eq!(notice(Some(State::Thinking), &event(State::Thinking)), None);
        assert_eq!(notice(Some(State::Working), &event(State::Thinking)), None);
        assert_eq!(notice(Some(State::Idle), &event(State::Sleeping)), None);
        assert_eq!(
            notice(Some(State::Attention), &event(State::Attention)),
            None
        );
        assert_eq!(notice(Some(State::Error), &event(State::Error)), None);
        // 忙完收工
        assert_eq!(
            notice(Some(State::Working), &event(State::Idle)),
            Some(Notice::Finished)
        );
        assert_eq!(
            notice(Some(State::Thinking), &event(State::Sleeping)),
            Some(Notice::Finished)
        );
        // 忙着的时候要人确认、报错：只说那件事
        assert_eq!(
            notice(Some(State::Working), &event(State::Attention)),
            Some(Notice::Attention)
        );
        assert_eq!(
            notice(Some(State::Working), &event(State::Error)),
            Some(Notice::Error)
        );
        // 需要确认或报错之后回到空闲：不算刚干完活
        assert_eq!(notice(Some(State::Attention), &event(State::Idle)), None);
        assert_eq!(notice(Some(State::Error), &event(State::Sleeping)), None);
        // 确认完接着干：再说一次开始干活
        assert_eq!(
            notice(Some(State::Attention), &event(State::Working)),
            Some(Notice::Started)
        );
    }

    #[test]
    fn lines_are_said_for_each_notice() {
        assert_eq!(
            line("Gemini", &event(State::Thinking), Notice::Started),
            "Gemini 开始干活了"
        );
        assert_eq!(
            line(
                "Gemini",
                &with_tool(State::Working, "bash"),
                Notice::Started
            ),
            "Gemini 开始干活了，正在用 bash"
        );
        // 带了工具名但不是执行中：不提工具
        assert_eq!(
            line(
                "Gemini",
                &with_tool(State::Thinking, "bash"),
                Notice::Started
            ),
            "Gemini 开始干活了"
        );
        assert_eq!(
            line("Gemini", &event(State::Attention), Notice::Attention),
            "Gemini 需要你看一眼"
        );
        assert_eq!(
            line("Gemini", &event(State::Error), Notice::Error),
            "Gemini 好像遇到报错了"
        );
        assert_eq!(
            line("Gemini", &event(State::Idle), Notice::Finished),
            "Gemini 干完活啦"
        );
    }

    #[test]
    fn keys_follow_the_documented_shape() {
        let longest = format!("a{}", "b".repeat(31));
        for key in ["a", "1", "gemini", "my-agent_1", longest.as_str()] {
            assert!(key_is_valid(key), "{key}");
        }
        let too_long = format!("a{}", "b".repeat(32));
        for key in [
            "",
            "-a",
            "_a",
            "Gemini",
            "a b",
            "a.b",
            "a/b",
            "中文",
            too_long.as_str(),
        ] {
            assert!(!key_is_valid(key), "{key}");
        }
    }

    #[test]
    fn tilde_expands_against_the_home_directory() {
        let home = std::ffi::OsStr::new("/Users/someone");
        assert_eq!(
            expand_tilde_in(Some(home), "~/g/pet-events.jsonl"),
            PathBuf::from("/Users/someone/g/pet-events.jsonl")
        );
        assert_eq!(
            expand_tilde_in(Some(home), "~"),
            PathBuf::from("/Users/someone")
        );
        // 不以 `~` 开头的路径、或者没有用户目录时原样返回
        assert_eq!(
            expand_tilde_in(Some(home), "/tmp/x.jsonl"),
            PathBuf::from("/tmp/x.jsonl")
        );
        assert_eq!(expand_tilde_in(Some(home), "a~/x"), PathBuf::from("a~/x"));
        assert_eq!(expand_tilde_in(None, "~/x"), PathBuf::from("~/x"));
    }

    #[test]
    fn agents_are_read_from_the_config_value() {
        let value = serde_json::json!({
            "custom_agents": [
                {"key": "gemini", "name": "Gemini CLI", "path": "/g/pet-events.jsonl"},
                {"key": " codex ", "path": " /tmp/codex.jsonl "},
                {"key": "bad key", "path": "/x"},
                {"key": "gemini", "path": "/dup"},
                {"key": "nopath"},
                {"name": "没有 key", "path": "/x"},
                {"key": "empty", "path": "  "},
                {"key": "blank", "name": "  ", "path": "/b"},
                "junk",
                {"key": "num", "path": 7}
            ]
        });
        let agent = |key: &str, name: &str, path: &str| Agent {
            key: key.to_string(),
            name: name.to_string(),
            path: PathBuf::from(path),
        };
        assert_eq!(
            agents_from_value(&value),
            vec![
                agent("gemini", "Gemini CLI", "/g/pet-events.jsonl"),
                agent("codex", "codex", "/tmp/codex.jsonl"),
                agent("blank", "blank", "/b"),
            ]
        );
        for empty in [
            serde_json::json!({}),
            serde_json::json!({"custom_agents": "x"}),
            serde_json::json!({"custom_agents": [1, null]}),
            serde_json::Value::Null,
            serde_json::json!([]),
        ] {
            assert!(agents_from_value(&empty).is_empty(), "{empty}");
        }
    }

    #[test]
    fn agents_are_capped_at_the_limit() {
        let entries: Vec<_> = (0..MAX_AGENTS + 3)
            .map(|i| serde_json::json!({"key": format!("a{i}"), "path": format!("/e{i}")}))
            .collect();
        let agents = agents_from_value(&serde_json::json!({"custom_agents": entries}));
        assert_eq!(agents.len(), MAX_AGENTS);
        assert_eq!(agents[0].path, PathBuf::from("/e0"));
        assert_eq!(
            agents[MAX_AGENTS - 1].path,
            PathBuf::from(format!("/e{}", MAX_AGENTS - 1))
        );
    }

    #[test]
    fn enabled_list_is_toggled_inside_the_value() {
        let value = serde_json::json!({"custom_agents": [{"key": "a"}], "enabled": ["a", "b"]});
        assert!(enabled_in(&value, "a") && enabled_in(&value, "b"));
        assert!(!enabled_in(&value, "c"));
        assert!(!enabled_in(&serde_json::json!({}), "a"));
        assert!(!enabled_in(&serde_json::json!({"enabled": "a"}), "a"));
        assert!(!enabled_in(&serde_json::json!({"enabled": [1, null]}), "a"));

        let off = with_enabled(Some(&value), "a", false);
        assert_eq!(off["enabled"], serde_json::json!(["b"]));
        // 其余的键原样保留
        assert_eq!(off["custom_agents"], value["custom_agents"]);
        let on = with_enabled(Some(&value), "c", true);
        assert_eq!(on["enabled"], serde_json::json!(["a", "b", "c"]));
        // 已经在列表里再打开一次不会重复
        assert_eq!(
            with_enabled(Some(&value), "b", true)["enabled"],
            serde_json::json!(["a", "b"])
        );
        assert_eq!(
            with_enabled(Some(&value), "c", false)["enabled"],
            serde_json::json!(["a", "b"])
        );
        // 没有 config、或者值不是对象：从头建
        assert_eq!(
            with_enabled(None, "a", true),
            serde_json::json!({"enabled": ["a"]})
        );
        assert_eq!(
            with_enabled(Some(&serde_json::json!("x")), "a", true),
            serde_json::json!({"enabled": ["a"]})
        );
        assert_eq!(
            with_enabled(None, "a", false),
            serde_json::json!({"enabled": []})
        );
    }

    /// 建一个本测试专用的临时目录，返回里面事件文件的路径
    fn temp_file(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ds-pet-agent-link-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("events.jsonl")
    }

    fn temp_dir_of(path: &Path) -> &Path {
        path.parent().unwrap()
    }

    fn append(path: &Path, text: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn tail_skips_history_then_reads_new_lines() {
        let path = temp_file("tail");
        let mut tail = Tail::default();
        // 文件还不存在：报错，之后出现时从头对上
        assert!(tail.poll(&path).is_err());
        append(&path, "{\"state\": \"idle\"}\n");
        // 第一次对上：之前的内容是历史，不读
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        // 没有新内容
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        append(&path, "{\"state\": \"working\"}\n{\"event\": \"Stop\"}\n");
        assert_eq!(
            tail.poll(&path).unwrap(),
            vec![event(State::Working), event(State::Attention)]
        );
        // 半行留到下一次，补齐后读出
        append(&path, "{\"state\": \"err");
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        append(&path, "or\"}\n");
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Error)]);
        // 完整的一行后面跟了半行：只读出完整的那行
        append(&path, "{\"state\": \"idle\"}\n{\"state\": \"sle");
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Idle)]);
        append(&path, "eping\"}\n");
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Sleeping)]);
        // 认不出的行被跳过；没有换行结尾的最后一行不算完整
        append(
            &path,
            "garbage\n{\"state\": \"idle\"}\n{\"state\": \"error\"}",
        );
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Idle)]);
        append(&path, "\n");
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Error)]);
        // 文件被清空重写：当成新文件，已有的内容不读，之后追加的才读
        std::fs::write(&path, "{\"state\": \"working\"}\n").unwrap();
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        append(&path, "{\"state\": \"idle\"}\n");
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Idle)]);
        // 文件被删掉又出现：同样从头对上
        std::fs::remove_file(&path).unwrap();
        assert!(tail.poll(&path).is_err());
        append(&path, "{\"state\": \"working\"}\n");
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        let _ = std::fs::remove_dir_all(temp_dir_of(&path));
    }

    #[test]
    fn tail_reads_at_most_one_chunk_per_poll() {
        let path = temp_file("chunk");
        std::fs::write(&path, "").unwrap();
        let mut tail = Tail::default();
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        // 一行远超单次上限：每次只读上限那么多，读完整行之前不产出事件
        let filler = " ".repeat(MAX_CHUNK * 2);
        std::fs::write(
            &path,
            format!("{{\"state\": \"idle\", \"note\": \"{filler}\"}}\n"),
        )
        .unwrap();
        for _ in 0..2 {
            assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        }
        assert_eq!(tail.poll(&path).unwrap(), vec![event(State::Idle)]);
        assert_eq!(tail.poll(&path).unwrap(), Vec::new());
        // 上限内的多行一次读完
        append(&path, "{\"state\": \"error\"}\n{\"state\": \"working\"}\n");
        assert_eq!(
            tail.poll(&path).unwrap(),
            vec![event(State::Error), event(State::Working)]
        );
        let _ = std::fs::remove_dir_all(temp_dir_of(&path));
    }
}
