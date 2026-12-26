//! AI 对话：和一个 `OpenAI` 兼容的对话接口（DeepSeek，以及所有兼容服务）聊天，回复逐段流式显示。
//! 这里是对话的状态、请求与流式响应的解析、以及整帧画面的排版与光栅化，都是纯逻辑；
//! 窗口、键盘事件和网络线程在 `chat_window.rs` 与 `main.rs`。
//!
//! 接口约定：`POST {base_url}/chat/completions`，正文带 `stream: true`；回复是 SSE，每行 `data: {...}`，
//! 增量文本在 `choices[0].delta.content`，以 `data: [DONE]` 收尾。

use serde_json::{Value, json};

/// 默认的接口地址与模型（`DeepSeek`）
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
pub const DEFAULT_MODEL: &str = "deepseek-chat";
/// 默认的系统提示词
pub const DEFAULT_SYSTEM_PROMPT: &str =
    "你是一只住在用户桌面上的小宠物，说话简短、亲切，一般不超过三句话。";
/// 带上历史一起发过去时最多带最近几轮
pub const MAX_TURNS_SENT: usize = 12;
/// config 里用来录入对话 key 的键；与余额用的不是同一个，方便对话指向别家服务
pub const KEY_CONFIG: &str = "ai_api_key";
/// 钥匙串里的条目名
pub const KEY_ACCOUNT: &str = "ai-api-key";
/// 接口地址、模型、系统提示词的 config 键
pub const BASE_URL_CONFIG: &str = "ai_base_url";
pub const MODEL_CONFIG: &str = "ai_model";
pub const SYSTEM_PROMPT_CONFIG: &str = "ai_system_prompt";

/// 拼出对话接口的完整地址，地址末尾多不多斜杠都行
pub fn endpoint(base_url: &str) -> String {
    format!("{}/chat/completions", base_url.trim().trim_end_matches('/'))
}

/// 谁说的
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    User,
    Assistant,
}

/// 一轮发言
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub role: Role,
    pub content: String,
}

/// 对话窗当前的状态
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// 空闲，可以发下一条
    Idle,
    /// 回复正在一段段回来
    Streaming,
    /// 上一次请求失败，带着原因
    Failed(String),
}

/// 一次对话：历史、输入框里的字、光标位置和状态
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub turns: Vec<Turn>,
    pub input: String,
    /// 光标在输入框里的位置（字节下标，总落在字符边界上）
    pub caret: usize,
    pub status: Status,
}

/// 光标往哪边挪
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaretMove {
    Left,
    Right,
    /// 这一行的开头
    Home,
    /// 这一行的末尾
    End,
}

impl Chat {
    pub fn new() -> Self {
        Self {
            turns: Vec::new(),
            input: String::new(),
            caret: 0,
            status: Status::Idle,
        }
    }

    /// 回复是否还在路上
    pub fn is_streaming(&self) -> bool {
        self.status == Status::Streaming
    }

    /// 在光标处插入文字
    pub fn insert(&mut self, text: &str) {
        let mut at = self.caret.min(self.input.len());
        // 光标万一落在字符中间就往后挪到最近的字符边界
        while !self.input.is_char_boundary(at) {
            at += 1;
        }
        self.input.insert_str(at, text);
        self.caret = at + text.len();
    }

    /// 删掉光标前面的一个字；没有可删的返回 `false`
    pub fn backspace(&mut self) -> bool {
        let Some(ch) = self.input[..self.caret].chars().next_back() else {
            return false;
        };
        self.input
            .replace_range(self.caret - ch.len_utf8()..self.caret, "");
        self.caret -= ch.len_utf8();
        true
    }

    /// 删掉光标后面的一个字；没有可删的返回 `false`
    pub fn delete_ahead(&mut self) -> bool {
        let Some(ch) = self.input[self.caret..].chars().next() else {
            return false;
        };
        self.input
            .replace_range(self.caret..self.caret + ch.len_utf8(), "");
        true
    }

    /// 移动光标
    pub fn move_caret(&mut self, to: CaretMove) {
        self.caret = match to {
            CaretMove::Left => self.input[..self.caret]
                .chars()
                .next_back()
                .map_or(0, |c| self.caret - c.len_utf8()),
            CaretMove::Right => self.input[self.caret..]
                .chars()
                .next()
                .map_or(self.input.len(), |c| self.caret + c.len_utf8()),
            CaretMove::Home => self.input[..self.caret].rfind('\n').map_or(0, |i| i + 1),
            CaretMove::End => self.input[self.caret..]
                .find('\n')
                .map_or(self.input.len(), |i| self.caret + i),
        };
    }

    /// 把输入框里的字发出去：只有非空、且上一条回复已经收完时才受理。受理后清空输入框，返回要发送的文字
    pub fn submit(&mut self) -> Option<String> {
        if self.is_streaming() {
            return None;
        }
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return None;
        }
        self.turns.push(Turn {
            role: Role::User,
            content: text.clone(),
        });
        self.input.clear();
        self.caret = 0;
        self.status = Status::Streaming;
        Some(text)
    }

    /// 收到一段回复文字，接在最后一条回复后面（还没有就新建一条）
    pub fn push_delta(&mut self, delta: &str) {
        let streaming = self.is_streaming();
        match self.turns.last_mut() {
            Some(last) if last.role == Role::Assistant && streaming => {
                last.content.push_str(delta);
            }
            _ => self.turns.push(Turn {
                role: Role::Assistant,
                content: delta.to_string(),
            }),
        }
    }

    /// 这一条回复结束了：`Ok` 是正常收完，`Err` 带失败原因
    pub fn finish(&mut self, result: Result<(), String>) {
        self.status = match result {
            Ok(()) => Status::Idle,
            Err(e) => Status::Failed(e),
        };
    }

    /// 请求正文：系统提示词加上最近几轮历史，开流式输出
    pub fn request_body(&self, model: &str, system_prompt: &str) -> String {
        let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
        for turn in self.turns.iter().rev().take(MAX_TURNS_SENT).rev() {
            let role = match turn.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            messages.push(json!({ "role": role, "content": turn.content }));
        }
        json!({ "model": model, "stream": true, "messages": messages }).to_string()
    }
}

impl Default for Chat {
    fn default() -> Self {
        Self::new()
    }
}

/// 流式回复里的一行意味着什么
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// 一段增量文字
    Delta(String),
    /// 回复结束的标记
    Done,
    /// 空行、注释、心跳之类，可以忽略
    Ignore,
}

/// 解析流式回复的一行
pub fn parse_stream_line(line: &str) -> StreamEvent {
    let Some(data) = line.trim().strip_prefix("data:") else {
        return StreamEvent::Ignore;
    };
    let data = data.trim();
    if data == "[DONE]" {
        return StreamEvent::Done;
    }
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return StreamEvent::Ignore;
    };
    value
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
        .map_or(StreamEvent::Ignore, |text| {
            StreamEvent::Delta(text.to_string())
        })
}

/// 请求失败时接口回的 JSON 里通常写着原因，如 `{"error":{"message":"..."}}`；读不出来就把正文截短了给用户看
pub fn error_message(status: u16, body: &str) -> String {
    let from_json = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        v.pointer("/error/message")
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let detail = from_json.unwrap_or_else(|| body.chars().take(120).collect());
    let detail = detail.trim();
    if detail.is_empty() {
        format!("服务器返回 {status}")
    } else {
        format!("服务器返回 {status}：{detail}")
    }
}

// ---------- 画面 ----------

/// 输入的字深灰、回复蓝色、提示灰
const COLOR_USER: [u8; 3] = [60, 60, 60];
const COLOR_ASSISTANT: [u8; 3] = [20, 110, 200];
const COLOR_MUTED: [u8; 3] = [130, 130, 135];
const COLOR_ERROR: [u8; 3] = [200, 40, 40];
/// 底色浅灰、标题栏稍深、输入框白、输入框边线灰
const COLOR_BG: [u8; 3] = [248, 248, 250];
const COLOR_TITLE_BAR: [u8; 3] = [228, 228, 234];
const COLOR_BOX: [u8; 3] = [255, 255, 255];
const COLOR_BORDER: [u8; 3] = [190, 190, 198];
/// 字号的基准，各区域的高度按它的倍数算
pub const BASE_FONT_SIZE: f32 = 16.0;
const TITLE_EM: f32 = 2.2;
const INPUT_EM: f32 = 3.4;
const STATUS_EM: f32 = 1.5;
const PAD_EM: f32 = 0.6;
/// 关闭按钮「×」的宽度（按字号算）
const CLOSE_EM: f32 = 2.0;
/// 输入框里最多同时显示几行
const INPUT_LINES: usize = 2;
/// 输入框为空时显示的提示
const PLACEHOLDER: &str = "问点什么，回车发送";
const TITLE: &str = "和桌宠聊聊";
const CLOSE_GLYPH: &str = "×";

/// 排好版的一帧：各区域的位置都已换算成物理像素
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// 四周留白
    pub pad: u32,
    pub title_h: u32,
    pub status_h: u32,
    pub input_h: u32,
    /// 对话记录里能放下的行数
    pub visible_lines: usize,
    /// 输入框的左上角
    pub input_origin: (u32, u32),
    /// 关闭按钮所在的矩形（左上、右下，右下角不含）
    pub close_rect: (u32, u32, u32, u32),
}

/// 一行文字占的高度
pub fn line_height(font_size: f32) -> u32 {
    (font_size * 1.3).ceil() as u32
}

/// 算出各区域的位置
pub fn layout(width: u32, height: u32, font_size: f32) -> Frame {
    let scale = |em: f32| (em * font_size) as u32;
    let (title_h, status_h, input_h, pad) = (
        scale(TITLE_EM),
        scale(STATUS_EM),
        scale(INPUT_EM),
        scale(PAD_EM),
    );
    let area_h = height
        .saturating_sub(title_h)
        .saturating_sub(status_h)
        .saturating_sub(input_h);
    let visible_lines = (area_h / line_height(font_size).max(1)) as usize;
    let close_w = scale(CLOSE_EM);
    Frame {
        width,
        height,
        pad,
        title_h,
        status_h,
        input_h,
        visible_lines,
        input_origin: (pad, height.saturating_sub(input_h)),
        close_rect: (width.saturating_sub(close_w), 0, width, title_h),
    }
}

/// 对话记录排成行，只留最后 `max_lines` 行。每轮发言的第一行前面带「你：」或「宠物：」；
/// 回复还在路上而又一个字都没到时先放一句「正在想…」占位
pub fn view_lines(chat: &Chat, max_lines: usize, wrap_width: f32) -> Vec<(String, [u8; 3])> {
    let mut lines = Vec::new();
    for (i, turn) in chat.turns.iter().enumerate() {
        let (prefix, color) = match turn.role {
            Role::User => ("你：", COLOR_USER),
            Role::Assistant => ("宠物：", COLOR_ASSISTANT),
        };
        let is_pending_reply = turn.role == Role::Assistant
            && turn.content.is_empty()
            && i + 1 == chat.turns.len()
            && chat.is_streaming();
        // 没收到任何字的回复（取消、出错）不留一行空话
        if turn.role == Role::Assistant && turn.content.is_empty() && !is_pending_reply {
            continue;
        }
        let text = if is_pending_reply {
            format!("{prefix}正在想…")
        } else {
            format!("{prefix}{}", turn.content)
        };
        for span in crate::text::wrap_default(&text, wrap_width) {
            lines.push((text[span.start..span.end].to_string(), color));
        }
    }
    let skip = lines.len().saturating_sub(max_lines);
    lines.split_off(skip)
}

/// 状态行上的字和颜色：出错时是原因，回复在路上时是「正在想…」，空闲时没有
pub fn status_text(status: &Status) -> Option<(String, [u8; 3])> {
    match status {
        Status::Idle => None,
        Status::Streaming => Some(("正在想…".to_string(), COLOR_MUTED)),
        Status::Failed(e) => Some((format!("出错了：{e}"), COLOR_ERROR)),
    }
}

/// 画布：一整帧的像素与它的尺寸，负责铺色和写字
struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: usize,
    height: usize,
}

impl Canvas<'_> {
    /// 铺满一种颜色，不透明
    fn fill_all(&mut self, color: [u8; 3]) {
        let (chunks, _) = self.pixels.as_chunks_mut::<4>();
        for p in chunks {
            p[..3].copy_from_slice(&color);
            p[3] = 255;
        }
    }

    /// 铺一个矩形，颜色不透明；超出画面的部分自动裁掉
    fn fill_rect(&mut self, rect: Rect, color: [u8; 3]) {
        let Rect {
            left,
            top,
            width,
            height,
        } = rect;
        for py in top..(top + height).min(self.height) {
            for px in left..(left + width).min(self.width) {
                let i = (py * self.width + px) * 4;
                self.pixels[i..i + 3].copy_from_slice(&color);
                self.pixels[i + 3] = 255;
            }
        }
    }

    /// 把一行文字以指定颜色叠在画面上；越界的像素丢掉
    fn draw_text(&mut self, left: usize, top: usize, text: &str, font_size: f32, color: [u8; 3]) {
        let Some((glyphs, gw, gh)) = crate::text::rasterize_line(text, font_size) else {
            return;
        };
        let (gw, gh) = (gw as usize, gh as usize);
        for gy in 0..gh {
            let py = top + gy;
            if py >= self.height {
                continue;
            }
            for gx in 0..gw {
                let px = left + gx;
                if px >= self.width {
                    continue;
                }
                let src = (gy * gw + gx) * 4;
                let alpha = u16::from(glyphs[src + 3]);
                if alpha == 0 {
                    continue;
                }
                let dst = (py * self.width + px) * 4;
                for c in 0..3 {
                    let bg = u16::from(self.pixels[dst + c]);
                    self.pixels[dst + c] =
                        ((bg * (255 - alpha) + u16::from(color[c]) * alpha) / 255) as u8;
                }
            }
        }
    }
}

/// 画面上的一个矩形（物理像素）
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

/// 一段文字的像素宽度；拿不到字体时是 0
fn text_width(text: &str, font_size: f32) -> u32 {
    crate::text::rasterize_line(text, font_size).map_or(0, |(_, w, _)| w)
}

/// 输入框里的字按行排好后，光标落在第几行、离这一行开头多远（像素）
/// 返回 (行下标, 光标的横坐标)
fn caret_position(
    input: &str,
    caret: usize,
    spans: &[crate::text::LineSpan],
    font_size: f32,
) -> (usize, u32) {
    let mut line = 0;
    for (i, span) in spans.iter().enumerate() {
        if caret >= span.start {
            line = i;
        }
    }
    let (start, end) = spans
        .get(line)
        .map_or((0, 0), |span| (span.start, span.end));
    let head = input.get(start..caret.min(end).max(start)).unwrap_or("");
    (line, text_width(head, font_size))
}

/// 输入框：白底、一圈边线，里面是输入的字与光标；没有字的时候显示输入提示
fn draw_input(
    canvas: &mut Canvas<'_>,
    chat: &Chat,
    frame: &Frame,
    font_size: f32,
    caret_visible: bool,
) {
    let (w, pad, lh) = (
        frame.width as usize,
        frame.pad as usize,
        line_height(font_size) as usize,
    );
    // 输入框：白底、一圈边线
    let (ix, iy) = (frame.input_origin.0 as usize, frame.input_origin.1 as usize);
    let (iw, ih) = (w - 2 * pad, frame.input_h as usize);
    canvas.fill_rect(
        Rect {
            left: ix,
            top: iy,
            width: iw,
            height: ih,
        },
        COLOR_BOX,
    );
    for border in [
        Rect {
            left: ix,
            top: iy,
            width: iw,
            height: 1,
        },
        Rect {
            left: ix,
            top: iy + ih.saturating_sub(1),
            width: iw,
            height: 1,
        },
        Rect {
            left: ix,
            top: iy,
            width: 1,
            height: ih,
        },
        Rect {
            left: ix + iw.saturating_sub(1),
            top: iy,
            width: 1,
            height: ih,
        },
    ] {
        canvas.fill_rect(border, COLOR_BORDER);
    }

    // 输入框里的字：最多显示最后几行，光标跟着走
    let inner_w = (iw - 2 * pad) as f32;
    let spans = crate::text::wrap_default(&chat.input, inner_w);
    let first_shown = spans.len().saturating_sub(INPUT_LINES);
    for (i, span) in spans.iter().enumerate().skip(first_shown) {
        let text = &chat.input[span.start..span.end];
        canvas.draw_text(
            ix + pad,
            iy + pad / 2 + (i - first_shown) * lh,
            text,
            font_size,
            COLOR_USER,
        );
    }
    let (caret_line, caret_x) = caret_position(&chat.input, chat.caret, &spans, font_size);
    if caret_visible && caret_line >= first_shown {
        canvas.fill_rect(
            Rect {
                left: ix + pad + caret_x as usize,
                top: iy + pad / 2 + (caret_line - first_shown) * lh,
                width: 2,
                height: font_size as usize,
            },
            COLOR_USER,
        );
    }
    if chat.input.is_empty() {
        canvas.draw_text(ix + pad, iy + pad / 2, PLACEHOLDER, font_size, COLOR_MUTED);
    }
}

/// 画出对话窗的一整帧：标题栏、对话记录、状态行、输入框和光标。`caret_visible` 是光标此刻亮不亮（闪烁用）
pub fn render_frame(chat: &Chat, frame: &Frame, font_size: f32, caret_visible: bool) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (pad, lh) = (frame.pad as usize, line_height(font_size) as usize);
    let mut pixels = vec![0u8; w * h * 4];
    let mut canvas = Canvas {
        pixels: &mut pixels,
        width: w,
        height: h,
    };
    canvas.fill_all(COLOR_BG);

    // 标题栏与关闭按钮
    canvas.fill_rect(
        Rect {
            left: 0,
            top: 0,
            width: w,
            height: frame.title_h as usize,
        },
        COLOR_TITLE_BAR,
    );
    let title_y = (frame.title_h as usize).saturating_sub(lh) / 2;
    canvas.draw_text(pad, title_y, TITLE, font_size, COLOR_USER);
    let (cx0, _, cx1, _) = frame.close_rect;
    let close_left =
        cx0 as usize + (cx1 - cx0) as usize / 2 - text_width(CLOSE_GLYPH, font_size) as usize / 2;
    canvas.draw_text(close_left, title_y, CLOSE_GLYPH, font_size, COLOR_USER);

    // 对话记录
    let wrap_width = (w - 2 * pad) as f32;
    let mut top = frame.title_h as usize;
    for (text, color) in view_lines(chat, frame.visible_lines, wrap_width) {
        canvas.draw_text(pad, top, &text, font_size, color);
        top += lh;
    }

    draw_input(&mut canvas, chat, frame, font_size, caret_visible);

    // 状态行
    if let Some((text, color)) = status_text(&chat.status) {
        canvas.draw_text(
            pad,
            (frame.input_origin.1 as usize).saturating_sub(frame.status_h as usize),
            &text,
            font_size,
            color,
        );
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Turn {
        Turn {
            role: Role::User,
            content: text.to_string(),
        }
    }

    fn assistant(text: &str) -> Turn {
        Turn {
            role: Role::Assistant,
            content: text.to_string(),
        }
    }

    #[test]
    fn endpoint_tolerates_trailing_slash_and_space() {
        assert_eq!(
            endpoint("https://api.deepseek.com"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            endpoint(" https://x.y/v1/ "),
            "https://x.y/v1/chat/completions"
        );
    }

    #[test]
    fn typing_inserts_at_caret_and_moves_it() {
        let mut chat = Chat::new();
        chat.insert("你好");
        assert_eq!((chat.input.as_str(), chat.caret), ("你好", "你好".len()));
        chat.move_caret(CaretMove::Left);
        chat.insert("a");
        assert_eq!(chat.input, "你a好");
        // 光标落在字符中间时往后挪到边界再插入
        chat.caret = 1;
        chat.insert("!");
        assert_eq!(chat.input, "你!a好");
        chat.move_caret(CaretMove::End);
        chat.insert("z");
        assert_eq!(chat.input, "你!a好z");
    }

    #[test]
    fn deleting_removes_whole_characters_on_either_side() {
        let mut chat = Chat::new();
        assert!(!chat.backspace());
        assert!(!chat.delete_ahead());
        chat.insert("中文ab");
        chat.move_caret(CaretMove::Home);
        assert_eq!(chat.caret, 0);
        assert!(chat.delete_ahead());
        assert_eq!(chat.input, "文ab");
        assert!(!chat.backspace());
        chat.move_caret(CaretMove::Right);
        chat.move_caret(CaretMove::Left);
        assert_eq!(chat.caret, 0);
        chat.move_caret(CaretMove::End);
        assert!(chat.backspace());
        assert_eq!(chat.input, "文a");
        assert_eq!(chat.caret, "文a".len());
        chat.move_caret(CaretMove::Left);
        chat.move_caret(CaretMove::Left);
        chat.move_caret(CaretMove::Left);
        assert_eq!(chat.caret, 0);
        chat.move_caret(CaretMove::Right);
        chat.move_caret(CaretMove::Right);
        chat.move_caret(CaretMove::Right);
        assert_eq!(chat.caret, chat.input.len());
    }

    #[test]
    fn home_and_end_stay_on_the_current_line() {
        let mut chat = Chat::new();
        chat.insert("第一行\n第二行");
        chat.move_caret(CaretMove::Home);
        assert_eq!(chat.caret, "第一行\n".len());
        chat.move_caret(CaretMove::Left);
        chat.move_caret(CaretMove::Home);
        assert_eq!(chat.caret, 0);
        chat.move_caret(CaretMove::Right);
        chat.move_caret(CaretMove::Right);
        chat.move_caret(CaretMove::End);
        assert_eq!(chat.caret, "第一行".len());
    }

    #[test]
    fn submit_clears_input_and_waits_for_the_reply() {
        let mut chat = Chat::new();
        assert_eq!(chat.submit(), None, "空输入不发送");
        chat.insert("  讲个笑话  ");
        assert_eq!(chat.submit().as_deref(), Some("讲个笑话"));
        assert_eq!(chat.turns, [user("讲个笑话")]);
        assert_eq!(chat.input, "");
        assert!(chat.is_streaming());
        // 回复没回来之前不能再发
        chat.insert("再讲一个");
        assert_eq!(chat.submit(), None);
        assert_eq!(chat.turns.len(), 1);
    }

    #[test]
    fn reply_text_arrives_in_pieces() {
        let mut chat = Chat::new();
        chat.insert("你好");
        chat.submit();
        chat.push_delta("你");
        chat.push_delta("好呀");
        assert_eq!(chat.turns, [user("你好"), assistant("你好呀")]);
        chat.finish(Ok(()));
        assert_eq!(chat.status, Status::Idle);
        // 收完之后的零散片段算新一轮回复的开始，不会接在上一条后面
        chat.push_delta("又");
        assert_eq!(chat.turns.last(), Some(&assistant("又")));
    }

    #[test]
    fn failures_reset_the_status() {
        let mut chat = Chat::new();
        chat.insert("在吗");
        chat.submit();
        chat.finish(Err("服务器返回 500".to_string()));
        assert_eq!(chat.status, Status::Failed("服务器返回 500".to_string()));
        assert!(!chat.is_streaming());
        // 失败后可以接着发
        chat.insert("再试试");
        assert_eq!(chat.submit().as_deref(), Some("再试试"));
        chat.finish(Ok(()));
        assert_eq!(chat.status, Status::Idle);
    }

    #[test]
    fn request_carries_system_prompt_and_recent_history() {
        let mut chat = Chat::new();
        for i in 0..(MAX_TURNS_SENT + 3) {
            chat.turns.push(user(&format!("第 {i} 条")));
        }
        let body: Value = serde_json::from_str(&chat.request_body("m", "提示词")).unwrap();
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["model"], json!("m"));
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(
            messages[0],
            json!({ "role": "system", "content": "提示词" })
        );
        assert_eq!(messages.len(), 1 + MAX_TURNS_SENT);
        // 丢掉的是最早的几条
        assert_eq!(messages[1]["content"], json!("第 3 条"));
        assert_eq!(messages[4]["content"], json!("第 6 条"));
        assert_eq!(
            messages.last().unwrap()["content"],
            json!(format!("第 {} 条", MAX_TURNS_SENT + 2))
        );
        // 角色按各自的身份写
        chat.turns.push(assistant("好"));
        let body: Value = serde_json::from_str(&chat.request_body("m", "提示词")).unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.last().unwrap()["role"], json!("assistant"));
        assert_eq!(messages[1]["role"], json!("user"));
    }

    #[test]
    fn stream_lines_are_classified() {
        assert_eq!(
            parse_stream_line(r#"data: {"choices":[{"delta":{"content":"你"}}]}"#),
            StreamEvent::Delta("你".to_string())
        );
        assert_eq!(
            parse_stream_line("  data: {\"choices\":[{\"delta\":{\"content\":\"好\"}}]}\r"),
            StreamEvent::Delta("好".to_string())
        );
        assert_eq!(parse_stream_line("data: [DONE]"), StreamEvent::Done);
        for ignored in [
            "",
            ": keep-alive",
            "event: message",
            "data:",
            "data: not json",
            r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":42}}]}"#,
            r#"data: {"choices":[]}"#,
            r#"{"choices":[{"delta":{"content":"没有 data 前缀"}}]}"#,
        ] {
            assert_eq!(
                parse_stream_line(ignored),
                StreamEvent::Ignore,
                "{ignored:?}"
            );
        }
    }

    #[test]
    fn error_messages_prefer_the_reason_from_json() {
        assert_eq!(
            error_message(
                401,
                r#"{"error":{"message":"Authentication Fails, Your api key: ****abcd is invalid"}}"#
            ),
            "服务器返回 401：Authentication Fails, Your api key: ****abcd is invalid"
        );
        // 不是 JSON 时把正文截短
        let long = "x".repeat(500);
        let shown = error_message(502, &long);
        assert_eq!(shown, format!("服务器返回 502：{}", "x".repeat(120)));
        assert_eq!(error_message(503, "   "), "服务器返回 503");
        assert_eq!(
            error_message(500, "<html>bad gateway</html>"),
            "服务器返回 500：<html>bad gateway</html>"
        );
    }

    #[test]
    fn layout_stacks_the_regions_without_gaps() {
        let f = layout(400, 600, 16.0);
        assert_eq!(
            (f.pad, f.title_h, f.status_h, f.input_h),
            ((0.6 * 16.0) as u32, 35, 24, 54)
        );
        assert_eq!(f.input_origin, (f.pad, 600 - f.input_h));
        assert_eq!(f.close_rect, (368, 0, 400, 35));
        let area = 600 - f.title_h - f.status_h - f.input_h;
        assert_eq!(f.visible_lines as u32, area / line_height(16.0));
        // 缩放系数跟着字号走
        let big = layout(800, 1200, 32.0);
        assert_eq!((big.title_h, big.input_h), (70, 108));
        assert_eq!(big.visible_lines, f.visible_lines);
        // 窗口太矮时一行都放不下，也不 panic
        assert_eq!(layout(10, 5, 16.0).visible_lines, 0);
    }

    #[test]
    fn view_lines_keep_the_tail_and_prefix_each_turn() {
        let mut chat = Chat::new();
        chat.turns = vec![user("一"), assistant("二"), user("三")];
        let lines = view_lines(&chat, 10, 10_000.0);
        let texts: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(texts, ["你：一", "宠物：二", "你：三"]);
        assert_eq!(lines[0].1, COLOR_USER);
        assert_eq!(lines[1].1, COLOR_ASSISTANT);
        assert_eq!(view_lines(&chat, 2, 10_000.0).len(), 2);
        assert_eq!(view_lines(&chat, 0, 10_000.0), []);
        // 回复在路上但一个字没到：占位一行
        chat.status = Status::Streaming;
        chat.turns.push(assistant(""));
        let tail = view_lines(&chat, 1, 10_000.0);
        assert_eq!(tail[0].0, "宠物：正在想…");
        // 收完之后空的回复不占位
        chat.status = Status::Idle;
        assert_eq!(view_lines(&chat, 1, 10_000.0)[0].0, "你：三");
    }

    #[test]
    fn status_line_shows_progress_or_failure() {
        assert_eq!(status_text(&Status::Idle), None);
        assert_eq!(
            status_text(&Status::Streaming),
            Some(("正在想…".to_string(), COLOR_MUTED))
        );
        assert_eq!(
            status_text(&Status::Failed("没网".to_string())),
            Some(("出错了：没网".to_string(), COLOR_ERROR))
        );
    }

    #[test]
    fn frame_is_opaque_with_a_title_bar_and_an_input_box() {
        let frame = layout(400, 600, 16.0);
        let mut chat = Chat::new();
        chat.insert("你好");
        let pixels = render_frame(&chat, &frame, 16.0, false);
        assert_eq!(pixels.len(), (400 * 600 * 4) as usize);
        assert!(pixels.chunks(4).all(|p| p[3] == 255), "每一像素都不透明");
        let at = |x: usize, y: usize| {
            let i = (y * 400 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        // 取样点都避开了文字与边线
        assert_eq!(at(390, 100), COLOR_BG, "对话记录区的底色");
        assert_eq!(at(390, 10), COLOR_TITLE_BAR, "标题栏");
        assert_eq!(at(5, 599), COLOR_BG, "输入框外面的留白");
        assert_eq!(at(200, 590), COLOR_BOX, "输入框里面");
        assert_eq!(at(5, 574), COLOR_BG, "输入框左边的留白");
    }

    #[test]
    fn caret_is_a_thin_bar_after_the_text_that_blinks() {
        let frame = layout(400, 600, 16.0);
        let mut chat = Chat::new();
        chat.insert("ab");
        let shown = render_frame(&chat, &frame, 16.0, true);
        let hidden = render_frame(&chat, &frame, 16.0, false);
        // 两种画面只在光标那两列、一个字高的地方不同
        let coords: Vec<(usize, usize)> = shown
            .chunks(4)
            .zip(hidden.chunks(4))
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| (i % 400, i / 400))
            .collect();
        assert_eq!(coords.len(), 2 * 16);
        // 光标紧挨在输入的字后面：横坐标是输入框内边距加上「ab」的像素宽度
        let spans = crate::text::wrap_default("ab", 300.0);
        let (_, text_w) = caret_position("ab", 2, &spans, 16.0);
        let caret_x = frame.pad as usize + frame.pad as usize + text_w as usize;
        let caret_top = frame.input_origin.1 as usize + frame.pad as usize / 2;
        assert_eq!(
            (coords[0], coords[coords.len() - 1]),
            ((caret_x, caret_top), (caret_x + 1, caret_top + 15))
        );
    }

    #[test]
    fn empty_input_shows_the_placeholder() {
        let frame = layout(400, 600, 16.0);
        let chat = Chat::new();
        let mut empty = render_frame(&chat, &frame, 16.0, false);
        // 把提示那一行抹掉再比较：提示是灰字，输入框里其余地方是白的
        let iy = frame.input_origin.1 as usize + frame.pad as usize / 2;
        let mut has_gray = false;
        for y in iy..iy + 16 {
            for x in frame.pad as usize..200 {
                let i = (y * 400 + x) * 4;
                let px = [empty[i], empty[i + 1], empty[i + 2]];
                if px == COLOR_MUTED {
                    has_gray = true;
                    empty[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        assert!(has_gray, "没有画出输入提示");
    }

    #[test]
    fn caret_position_walks_the_wrapped_lines() {
        let spans = crate::text::wrap_default("你好", 300.0);
        assert_eq!(caret_position("你好", "你好".len(), &spans, 16.0).0, 0);
        assert!(caret_position("你好", "你好".len(), &spans, 16.0).1 > 0);
        let spans = crate::text::wrap_default("a\nb", 300.0);
        assert_eq!(caret_position("a\nb", 0, &spans, 16.0), (0, 0));
        // 光标停在换行后面落在第二行；越界的位置按末尾算
        assert_eq!(caret_position("a\nb", 2, &spans, 16.0).0, spans.len() - 1);
        assert_eq!(caret_position("a\nb", 99, &spans, 16.0).0, spans.len() - 1);
        assert_eq!(caret_position("a\nb", 99, &[], 16.0), (0, 0));
    }
}
