//! 气泡窗口的创建与渲染。这一层把 `bubble.rs` 的逻辑接到真实窗口和 GPU 上，不计入覆盖率统计。
//! 布局、分页、光栅化等纯逻辑在 `bubble.rs`。

use std::sync::Arc;
use std::time::Instant;

use winit::dpi::{LogicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId, WindowLevel};

use crate::bubble::{
    BUBBLE_DURATION_SECS, BUBBLE_FONT_SIZE, BUBBLE_MAX_WIDTH, BUBBLE_PADDING, bubble_height,
    bubble_position, bubble_size, fit_image_size, pad_to_height, paginate,
    render_bubble_image_pixels, render_bubble_pixels, text_line_width,
};
use crate::render::{Gpu, PetSurface};

/// 气泡窗口：在所属宠物上方显示文字或配图，长文分页、点击翻页，超时由 main 关闭
pub struct BubbleWindow {
    window: Arc<Window>,
    surface: PetSurface,
    gpu: Arc<Gpu>,
    pet_id: WindowId,
    #[cfg(target_os = "windows")]
    hwnd: Option<windows::Win32::Foundation::HWND>,
    #[cfg(target_os = "windows")]
    bitmap: Option<crate::platform::windows_layered::LayeredBitmap>,
    /// 预渲染的每一页像素与尺寸，文字页与配图页结构相同
    pages: Vec<(Vec<u8>, u32, u32)>,
    page_idx: usize,
    /// 窗口尺寸（逻辑像素，跟随宠物时复算位置用）
    size: (f64, f64),
    /// 窗口高度（物理像素），补齐各页高度时用
    pixel_h: u32,
    /// 上次设置的窗口位置，位置没有变化就不重复调用 `set_outer_position`
    last_pos: (f64, f64),
    expires_at: Instant,
}

impl BubbleWindow {
    /// 文字气泡：换行分页后逐页光栅化。`ui_scale` 是窗口的缩放系数，字号按它放大，文字以物理像素光栅化，贴到屏幕上不再放大
    #[allow(clippy::too_many_arguments)]
    pub fn new_text(
        event_loop: &ActiveEventLoop,
        gpu: &Arc<Gpu>,
        pet_id: WindowId,
        pet_pos: (f64, f64),
        pet_size: (f64, f64),
        ui_scale: f64,
        text: &str,
        duration_secs: f64,
    ) -> Self {
        let font_size = BUBBLE_FONT_SIZE * ui_scale;
        let wrap_width = (BUBBLE_MAX_WIDTH - BUBBLE_PADDING * 2.0) * ui_scale;
        let lines = crate::text::wrap_default(text, wrap_width as f32);
        let pages: Vec<Vec<crate::text::LineSpan>> = paginate(&lines);
        // 各页宽度统一取最长的一页，翻页时窗口不跳动
        let width = pages
            .iter()
            .map(|page| {
                bubble_size(
                    page.len(),
                    text_line_width(text, page, font_size),
                    font_size,
                )
                .0
            })
            .fold(0.0, f64::max) as u32;
        let pages: Vec<(Vec<u8>, u32, u32)> = pages
            .into_iter()
            .map(|page| {
                let h = bubble_height(page.len(), font_size) as u32;
                (
                    render_bubble_pixels(text, &page, font_size, width),
                    width,
                    h,
                )
            })
            .collect();
        Self::from_pages(
            event_loop,
            gpu,
            pet_id,
            pet_pos,
            pet_size,
            ui_scale,
            pages,
            duration_secs,
        )
    }

    /// 配图气泡：按 config `bubble_image_scale` 等比缩放后铺在气泡底色上，尺寸同样乘上窗口的缩放系数；解码失败返回 None
    #[allow(clippy::too_many_arguments)]
    pub fn new_image(
        event_loop: &ActiveEventLoop,
        gpu: &Arc<Gpu>,
        pet_id: WindowId,
        pet_pos: (f64, f64),
        pet_size: (f64, f64),
        ui_scale: f64,
        png: &[u8],
        duration_secs: f64,
    ) -> Option<Self> {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let reader = decoder.read_info().ok()?;
        let (iw, ih) = (reader.info().width, reader.info().height);
        let scale = crate::config::get_f64("bubble_image_scale").unwrap_or(1.0);
        let (tw, th) = fit_image_size(iw, ih, scale);
        let target = (
            (f64::from(tw) * ui_scale).round() as u32,
            (f64::from(th) * ui_scale).round() as u32,
        );
        let pad = (BUBBLE_PADDING * ui_scale).round() as u32;
        let pixels = render_bubble_image_pixels(png, target, pad)?;
        Some(Self::from_pages(
            event_loop,
            gpu,
            pet_id,
            pet_pos,
            pet_size,
            ui_scale,
            vec![(pixels, target.0 + pad * 2, target.1 + pad * 2)],
            duration_secs,
        ))
    }

    /// 窗口按最大一页的尺寸创建：翻页只换内容，尺寸不变，避免窗口跳动。`pages` 里每页的尺寸是物理像素，窗口按它创建，内容纹理 1:1 铺满
    #[allow(clippy::too_many_arguments)]
    fn from_pages(
        event_loop: &ActiveEventLoop,
        gpu: &Arc<Gpu>,
        pet_id: WindowId,
        pet_pos: (f64, f64),
        pet_size: (f64, f64),
        ui_scale: f64,
        pages: Vec<(Vec<u8>, u32, u32)>,
        duration_secs: f64,
    ) -> Self {
        let (w, h) = pages.iter().fold((0u32, 0u32), |(mw, mh), (_, pw, ph)| {
            (mw.max(*pw), mh.max(*ph))
        });
        let (w, h) = (w.max(1), h.max(1));
        let (lw, lh) = (f64::from(w) / ui_scale, f64::from(h) / ui_scale);
        let (x, y) = bubble_position(pet_pos, pet_size, (lw, lh));
        let duration = if duration_secs > 0.0 {
            duration_secs
        } else {
            BUBBLE_DURATION_SECS
        };

        let attrs = Window::default_attributes()
            .with_title("ds-pet-bubble")
            .with_inner_size(PhysicalSize::new(w, h))
            .with_position(LogicalPosition::new(x, y))
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_active(false);
        // Windows 上气泡窗口也会在任务栏占一格
        #[cfg(target_os = "windows")]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs.with_skip_taskbar(true)
        };
        let window = Arc::new(event_loop.create_window(attrs).unwrap());
        #[cfg(not(target_os = "windows"))]
        let surface = gpu
            .create_surface(window.clone(), (w, h))
            .expect("气泡 surface 创建失败");
        #[cfg(target_os = "windows")]
        let (surface, hwnd, bitmap) = {
            let surface = gpu.create_surface(&window, (w, h));
            let hwnd = crate::platform::windows_layered::hwnd(&window);
            if let Some(h) = hwnd {
                crate::platform::windows_layered::make_layered(h);
            }
            let size = window.inner_size();
            let bitmap = crate::platform::windows_layered::LayeredBitmap::new(
                size.width.max(1),
                size.height.max(1),
            );
            (surface, hwnd, bitmap)
        };

        let bubble = Self {
            window,
            surface,
            gpu: gpu.clone(),
            pet_id,
            #[cfg(target_os = "windows")]
            hwnd,
            #[cfg(target_os = "windows")]
            bitmap,
            pages,
            page_idx: 0,
            size: (lw, lh),
            pixel_h: h,
            last_pos: (x, y),
            expires_at: Instant::now() + std::time::Duration::from_secs_f64(duration),
        };
        bubble.render_page();
        bubble
    }

    /// 把当前页上传到 GPU。纹理是按最大的一页创建的，所以行数少的页要先在下方补到同样的高度
    fn render_page(&self) {
        let (pixels, width, _) = &self.pages[self.page_idx];
        let pixels = pad_to_height(pixels, *width, self.pixel_h);
        self.surface.upload(&self.gpu, &pixels);
        self.window.request_redraw();
    }

    /// 翻到下一页；已在末页返回 false，由调用方关闭窗口
    pub fn next_page(&mut self) -> bool {
        if self.page_idx + 1 >= self.pages.len() {
            return false;
        }
        self.page_idx += 1;
        self.render_page();
        true
    }

    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    /// 气泡所属宠物的窗口 id（跟随移动时定位用）
    pub fn pet_id(&self) -> WindowId {
        self.pet_id
    }

    /// 跟随所属宠物移动；目标位置没有变化就不重复挪动窗口
    pub fn follow(&mut self, pet_pos: (f64, f64), pet_size: (f64, f64)) {
        let (x, y) = bubble_position(pet_pos, pet_size, self.size);
        if (x, y) != self.last_pos {
            self.last_pos = (x, y);
            self.window.set_outer_position(LogicalPosition::new(x, y));
        }
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    /// 渲染到屏幕（RedrawRequested 时由 main 调用）。窗口刚创建时 surface 还取不到帧，这一帧会被跳过；遇到这种情况就再请求一次重绘，直到画出来为止
    pub fn draw(&mut self) {
        #[cfg(not(target_os = "windows"))]
        let presented = match self.surface.render(&self.gpu) {
            Ok(presented) => presented,
            // 配置过期时 render 里已经重新配置过，下一帧重画即可
            Err(crate::render::SurfaceLost::Outdated) => false,
            Err(e) => {
                log::error!("气泡渲染失败：{e:?}");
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
                    log::error!("气泡渲染失败：{e:?}");
                    return;
                }
            }
        };
        if !presented {
            self.window.request_redraw();
        }
    }
}
