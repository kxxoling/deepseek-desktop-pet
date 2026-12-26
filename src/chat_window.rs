//! 对话窗口：把 `chat.rs` 的状态与画面接到真实窗口、键盘事件和输入法上。这一层不计入覆盖率统计；
//! 对话状态、协议解析、排版与光栅化都在 `chat.rs`。
//!
//! 窗口无边框：标题栏与关闭按钮是自己画的，按住标题栏拖动靠窗口系统的拖动接口。文字输入走输入法事件（`Ime::Commit`），
//! 中文和英文都从那里进来；Windows 与 Linux 上没有经过输入法的按键另从键盘事件的字符里取。

use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId, WindowLevel};

use crate::chat::{self, Chat};
use crate::render::{Gpu, PetSurface};

/// 窗口的逻辑尺寸与字号
const WIDTH: f64 = 420.0;
const HEIGHT: f64 = 560.0;
const FONT_SIZE: f64 = chat::BASE_FONT_SIZE as f64;
/// 光标闪烁的周期
const CARET_BLINK: Duration = Duration::from_millis(530);

/// 处理一个窗口事件后希望主程序做的事
#[derive(Debug, PartialEq)]
pub enum ChatAction {
    None,
    /// 关掉这个窗口
    Close,
    /// 用户把输入框里的字发出去了
    Submit(String),
}

/// 对话窗口
pub struct ChatWindow {
    window: Arc<Window>,
    surface: PetSurface,
    gpu: Arc<Gpu>,
    #[cfg(target_os = "windows")]
    hwnd: Option<windows::Win32::Foundation::HWND>,
    #[cfg(target_os = "windows")]
    bitmap: Option<crate::platform::windows_layered::LayeredBitmap>,
    pub chat: Chat,
    /// 字号（物理像素），随窗口的缩放系数放大
    font_size: f32,
    /// 窗口内容区的尺寸（物理像素）
    size: (u32, u32),
    caret_visible: bool,
    caret_flipped_at: Instant,
    /// 上次重画的时间；光标闪烁按它节流
    drawn_at: Instant,
    /// Shift 是否按着：按着时回车是换行，不是发送
    shift_down: bool,
    /// 按住标题栏拖动中
    dragging: bool,
    /// 鼠标在窗口里的位置（物理像素），按下鼠标时用它判断点在了哪
    cursor: (f64, f64),
}

impl ChatWindow {
    pub fn new(event_loop: &ActiveEventLoop, gpu: &Arc<Gpu>) -> Self {
        let mut attrs = Window::default_attributes()
            .with_title("ds-pet-chat")
            .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        // 先出现在主屏中间
        if let Some(mon) = event_loop.primary_monitor() {
            let scale = mon.scale_factor();
            let size: LogicalSize<f64> = mon.size().to_logical(scale);
            attrs = attrs.with_position(LogicalPosition::new(
                (size.width - WIDTH) / 2.0,
                (size.height - HEIGHT) / 2.0,
            ));
        }
        // Windows 上对话窗口也不在任务栏占格子
        #[cfg(target_os = "windows")]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs.with_skip_taskbar(true)
        };
        let window = Arc::new(event_loop.create_window(attrs).expect("对话窗口创建失败"));
        window.set_ime_allowed(true);
        let scale = window.scale_factor();
        let font_size = (FONT_SIZE * scale) as f32;
        let physical = window.inner_size();
        let size = (physical.width.max(1), physical.height.max(1));
        #[cfg(not(target_os = "windows"))]
        let surface = gpu
            .create_surface(window.clone(), size)
            .expect("对话窗口 surface 创建失败");
        #[cfg(target_os = "windows")]
        let (surface, hwnd, bitmap) = {
            let surface = gpu.create_surface(&window, size);
            let hwnd = crate::platform::windows_layered::hwnd(&window);
            if let Some(h) = hwnd {
                crate::platform::windows_layered::make_layered(h);
            }
            let bitmap = crate::platform::windows_layered::LayeredBitmap::new(size.0, size.1);
            (surface, hwnd, bitmap)
        };
        let mut chat_window = Self {
            window,
            surface,
            gpu: gpu.clone(),
            #[cfg(target_os = "windows")]
            hwnd,
            #[cfg(target_os = "windows")]
            bitmap,
            chat: Chat::new(),
            font_size,
            size,
            caret_visible: true,
            caret_flipped_at: Instant::now(),
            drawn_at: Instant::now(),
            shift_down: false,
            dragging: false,
            cursor: (0.0, 0.0),
        };
        chat_window.redraw();
        chat_window
    }

    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    /// 拉到最前并拿到键盘焦点
    pub fn focus(&self) {
        self.window.focus_window();
    }

    fn frame(&self) -> chat::Frame {
        chat::layout(self.size.0, self.size.1, self.font_size)
    }

    /// 按当前状态重画一帧并请求显示
    pub fn redraw(&mut self) {
        self.resize_if_needed();
        let frame = self.frame();
        let pixels = chat::render_frame(&self.chat, &frame, self.font_size, self.caret_visible);
        self.surface.upload(&self.gpu, &pixels);
        // 让输入法的候选框跟着光标走
        let scale = self.window.scale_factor();
        let wrap_width = (self.size.0 - 4 * frame.pad) as f32;
        let spans = crate::text::wrap_default(&self.chat.input, wrap_width);
        let caret_line = spans
            .iter()
            .rposition(|span| self.chat.caret >= span.start)
            .unwrap_or(0);
        let first_shown = spans.len().saturating_sub(2);
        let head_start = spans.get(caret_line).map_or(0, |s| s.start);
        let head_end = self
            .chat
            .caret
            .min(spans.get(caret_line).map_or(0, |s| s.end));
        let caret_x =
            crate::text::rasterize_line(&self.chat.input[head_start..head_end], self.font_size)
                .map_or(0, |(_, w, _)| w);
        let (ix, iy) = frame.input_origin;
        let shown_line = caret_line.saturating_sub(first_shown) as f64;
        self.window.set_ime_cursor_area(
            LogicalPosition::new(
                f64::from(ix + frame.pad + caret_x) / scale,
                f64::from(iy + frame.pad / 2) / scale
                    + shown_line * f64::from(chat::line_height(self.font_size)) / scale,
            ),
            LogicalSize::new(
                f64::from(self.font_size) / scale,
                f64::from(self.font_size) / scale,
            ),
        );
        self.drawn_at = Instant::now();
        self.window.request_redraw();
    }

    /// 窗口的物理尺寸变了（缩放系数变化）就跟着换字号、重建纹理
    fn resize_if_needed(&mut self) {
        let physical = self.window.inner_size();
        let size = (physical.width.max(1), physical.height.max(1));
        if size != self.size {
            self.size = size;
            self.font_size = (FONT_SIZE * self.window.scale_factor()) as f32;
            self.surface.resize(&self.gpu, size.0, size.1);
            #[cfg(target_os = "windows")]
            {
                self.bitmap = crate::platform::windows_layered::LayeredBitmap::new(size.0, size.1);
            }
        }
    }

    /// 画到屏幕上（`RedrawRequested` 时由主程序调用）。刚创建时 surface 还取不到帧，这一帧会被跳过，那就再请求一次
    pub fn draw(&mut self) {
        #[cfg(not(target_os = "windows"))]
        let presented = match self.surface.render(&self.gpu) {
            Ok(presented) => presented,
            Err(crate::render::SurfaceLost::Outdated) => false,
            Err(e) => {
                log::error!("对话窗口渲染失败：{e:?}");
                return;
            }
        };
        #[cfg(target_os = "windows")]
        let presented = {
            let (Some(h), Some(b)) = (self.hwnd, self.bitmap.as_mut()) else {
                return;
            };
            match self.surface.render(&self.gpu, h, b, u8::MAX) {
                Ok(presented) => presented,
                Err(e) => {
                    log::error!("对话窗口渲染失败：{e:?}");
                    return;
                }
            }
        };
        if !presented {
            self.window.request_redraw();
        }
    }

    /// 定时调用：到点就翻转光标的亮灭；返回 `true` 表示需要重画
    pub fn tick(&mut self, now: Instant) -> bool {
        if now.duration_since(self.caret_flipped_at) >= CARET_BLINK
            && now.duration_since(self.drawn_at) >= CARET_BLINK / 2
        {
            self.caret_visible = !self.caret_visible;
            self.caret_flipped_at = now;
            return true;
        }
        false
    }

    /// 处理一个发到对话窗口的事件
    // macOS 上按键自带的字符不从这里取（文字都走输入法事件），所以那个字段在那个平台用不上
    #[cfg_attr(target_os = "macos", allow(unused_variables))]
    pub fn on_window_event(&mut self, event: &WindowEvent) -> ChatAction {
        let chat = &mut self.chat;
        let mut needs_redraw = false;
        let mut action = ChatAction::None;
        match event {
            WindowEvent::ModifiersChanged(mods) => self.shift_down = mods.state().shift_key(),
            WindowEvent::CursorMoved { position, .. } => self.cursor = (position.x, position.y),
            WindowEvent::Ime(Ime::Commit(text)) => {
                chat.insert(text);
                needs_redraw = true;
            }
            WindowEvent::Ime(Ime::Disabled) => {
                // 焦点被输入法放开时重新要一次，不然中文输入会失效
                self.window.set_ime_allowed(true);
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        state: ElementState::Pressed,
                        logical_key,
                        text,
                        ..
                    },
                ..
            } => match logical_key.as_ref() {
                Key::Named(NamedKey::Enter) => {
                    if self.shift_down {
                        chat.insert("\n");
                        needs_redraw = true;
                    } else if let Some(prompt) = chat.submit() {
                        action = ChatAction::Submit(prompt);
                        needs_redraw = true;
                    }
                }
                Key::Named(NamedKey::Escape) => action = ChatAction::Close,
                Key::Named(NamedKey::Backspace) => needs_redraw |= chat.backspace(),
                Key::Named(NamedKey::Delete) => needs_redraw |= chat.delete_ahead(),
                Key::Named(NamedKey::ArrowLeft) => {
                    chat.move_caret(chat::CaretMove::Left);
                    needs_redraw = true;
                }
                Key::Named(NamedKey::ArrowRight) => {
                    chat.move_caret(chat::CaretMove::Right);
                    needs_redraw = true;
                }
                Key::Named(NamedKey::Home) => {
                    chat.move_caret(chat::CaretMove::Home);
                    needs_redraw = true;
                }
                Key::Named(NamedKey::End) => {
                    chat.move_caret(chat::CaretMove::End);
                    needs_redraw = true;
                }
                Key::Named(NamedKey::Space) => {
                    chat.insert(" ");
                    needs_redraw = true;
                }
                // macOS 上所有文字输入（包括英文）都走输入法事件，这里不再取字符，否则会重复
                #[cfg(not(target_os = "macos"))]
                Key::Character(_) => {
                    // 带控制键的按键（复制、粘贴、全选）文本里是控制字符，不往输入框里放
                    if let Some(text) = text
                        && !text.chars().any(char::is_control)
                    {
                        chat.insert(text);
                        needs_redraw = true;
                    }
                }
                _ => {}
            },
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => {
                    let frame = self.frame();
                    let (px, py) = self.cursor;
                    let (x0, y0, x1, y1) = frame.close_rect;
                    if px >= f64::from(x0)
                        && px < f64::from(x1)
                        && py >= f64::from(y0)
                        && py < f64::from(y1)
                    {
                        action = ChatAction::Close;
                    } else if py < f64::from(frame.title_h) {
                        self.dragging = true;
                        let _ = self.window.drag_window();
                    }
                }
                ElementState::Released => self.dragging = false,
            },
            _ => {}
        }
        if needs_redraw {
            self.caret_visible = true;
            self.caret_flipped_at = Instant::now();
            self.redraw();
        }
        action
    }
}
