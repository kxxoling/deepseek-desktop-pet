//! 看看屏幕：把宠物所在那块屏幕截下来交给能看图的模型，让它讲讲屏幕上是什么。
//! 截屏本身在各平台的 `platform` 里；这里负责把截图缩小、转成请求要的形状，以及发出请求。
//! 截图会发到 AI 接口，所以只在用户点了菜单，或 config `screen_watch_minutes` 设了主动去看的间隔时才做。
//! 能看图的模型不一定是平时对话用的那个，可以用 config `vision_model` 单独指定。

use crate::http::{self, Error};

/// 截图交给模型前最长的一边缩到多少像素：够看清内容，又不至于让请求太大
pub const MAX_WIDTH: u32 = 1280;
/// 对截图能做的几种事，各自的指令与放进对话窗口时的提问
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Task {
    /// 说说屏幕上在做什么
    Look,
    /// 按间隔主动看一眼，像宠物在旁边嘀咕
    Watch,
    /// 把屏幕上的字逐行转写出来
    Ocr,
    /// 把屏幕上的字翻译成中文
    Translate,
}

impl Task {
    /// 交给模型的指令
    pub fn prompt(self) -> &'static str {
        match self {
            Task::Look => "看看这张屏幕截图，简短地说说屏幕上在做什么。",
            Task::Watch => {
                "看看这张屏幕截图，用一两句话说说用户现在在干什么，语气像宠物在旁边小声嘀咕。"
            }
            Task::Ocr => {
                "把这张屏幕截图里能看清的文字逐行转写出来，保持原来的顺序和分段，只输出转写的结果，不要解释。"
            }
            Task::Translate => {
                "把这张屏幕截图里的文字翻译成中文，保持原来的顺序和分行，只输出译文，不要解释。"
            }
        }
    }

    /// 放进对话窗口时显示的提问
    pub fn question(self) -> &'static str {
        match self {
            Task::Look => "看看屏幕上在做什么？",
            Task::Watch => "刚才在干什么？",
            Task::Ocr => "屏幕上写了什么？",
            Task::Translate => "把屏幕上的字翻译成中文。",
        }
    }
}
/// 能看图的模型（config `vision_model`）；没设就沿用对话用的模型
pub const VISION_MODEL_CONFIG: &str = "vision_model";
/// 每隔多少分钟主动看一眼屏幕（config `screen_watch_minutes`），0 或不设是不主动看
pub const WATCH_MINUTES_CONFIG: &str = "screen_watch_minutes";
/// 等模型看图的时间比纯文字长
pub const LOOK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const RGBA: usize = 4;

/// 标准 Base64（带 `=` 补位），请求里的图片要用它编码
pub fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(char::from(ALPHABET[(n >> 18) as usize & 63]));
        out.push(char::from(ALPHABET[(n >> 12) as usize & 63]));
        // 后两格只有这一组凑满三个字节时才有内容
        for (shift, have) in [(6, chunk.len() > 1), (0, chunk.len() > 2)] {
            out.push(if have {
                char::from(ALPHABET[(n >> shift) as usize & 63])
            } else {
                '='
            });
        }
    }
    out
}

/// 把 RGBA 像素图按整数倍缩小：最长的边超过 `max_width` 时，每个目标像素取对应那一小块的平均色。
/// 只会缩小不会放大；缩完仍是 RGBA，行与行之间没有填充
pub fn downscale(
    src: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if width == 0 || height == 0 || src.len() != (width as usize * height as usize * RGBA) {
        return None;
    }
    // 缩小倍数取整数，免得边界上的像素归属算不清
    let factor = (width / max_width.max(1)).max(1);
    let (out_w, out_h) = (width / factor, height / factor);
    if factor == 1 {
        return Some((src.to_vec(), out_w, out_h));
    }
    let mut out = Vec::with_capacity(out_w as usize * out_h as usize * RGBA);
    for oy in 0..out_h {
        for ox in 0..out_w {
            let (mut sum, mut count) = ([0u64; RGBA], 0u64);
            for dy in 0..factor {
                let row = ((oy * factor + dy) * width) as usize;
                for dx in 0..factor {
                    let px = (row + (ox * factor + dx) as usize) * RGBA;
                    for c in 0..RGBA {
                        sum[c] += u64::from(src[px + c]);
                    }
                    count += 1;
                }
            }
            // 四舍五入
            for total in sum {
                out.push(((total + count / 2) / count) as u8);
            }
        }
    }
    Some((out, out_w, out_h))
}

/// 把 RGBA 像素编成 PNG
pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().ok()?.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// 把 PNG 解成 RGBA 像素
pub fn decode_png(png_bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buffer).ok()?;
    let (width, height) = (info.width, info.height);
    let pixels = &buffer[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::Rgb => pixels
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => pixels.iter().flat_map(|&p| [p, p, p, 255]).collect(),
        png::ColorType::GrayscaleAlpha => pixels
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        // 带调色板的图按调色板展开，透明度查 trns 表，表里没有的算不透明
        png::ColorType::Indexed => {
            let palette = reader.info().palette.clone()?;
            let alpha: Vec<u8> = reader.info().trns.clone().unwrap_or_default().into_owned();
            pixels
                .iter()
                .flat_map(|&i| {
                    let i = usize::from(i);
                    [
                        palette[i * 3],
                        palette[i * 3 + 1],
                        palette[i * 3 + 2],
                        alpha.get(i).copied().unwrap_or(255),
                    ]
                })
                .collect()
        }
    };
    Some((rgba, width, height))
}

/// 截图交出去之前的整理：解成像素、缩小、再编回 PNG
pub fn prepare(captured: &[u8], max_width: u32) -> Option<Vec<u8>> {
    if !captured.starts_with(PNG_SIGNATURE) {
        return None;
    }
    let (rgba, width, height) = decode_png(captured)?;
    let (rgba, width, height) = downscale(&rgba, width, height, max_width)?;
    encode_png(&rgba, width, height)
}

/// 带图片的一次提问的请求正文：模型要么能直接看图，要么这条请求会被它拒掉
pub fn request_body(model: &str, system_prompt: &str, prompt: &str, png: &[u8]) -> String {
    serde_json::json!({
        "model": model,
        "stream": false,
        "messages": [
            { "role": "system", "content": system_prompt },
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", base64(png)) } }
                ]
            }
        ]
    })
    .to_string()
}

/// 发出看图的请求，`endpoint` 做成参数便于测试
pub fn ask(endpoint: &str, key: &str, body: &str) -> Result<String, Error> {
    let headers = [
        (
            "Authorization".to_string(),
            format!("Bearer {}", key.trim()),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    let response = http::post_json_with_timeout(endpoint, &headers, body, LOOK_TIMEOUT)?;
    crate::explain::parse_reply(&response.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xff, 0xff, 0xff]), "/////w==");
    }

    #[test]
    fn downscale_averages_blocks_and_never_upscales() {
        // 四个像素：红、绿、蓝、白，缩成一个是它们的平均色
        let src: Vec<u8> = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]
        .to_vec();
        assert_eq!(
            downscale(&src, 2, 2, 1),
            Some((vec![128, 128, 128, 255], 1, 1))
        );
        // 上限不小于原宽时原样返回
        assert_eq!(downscale(&src, 2, 2, 2), Some((src.clone(), 2, 2)));
        assert_eq!(downscale(&src, 2, 2, 100), Some((src.clone(), 2, 2)));
        // 缩小倍数是整数：上限不小于原宽的一半时缩不了，原样返回
        assert_eq!(
            downscale(&src, 2, 2, 1).map(|(_, w, h)| (w, h)),
            Some((1, 1))
        );
        let nine: Vec<u8> = (0..9).flat_map(|i| [i, i, i, 255]).collect();
        assert_eq!(downscale(&nine, 3, 3, 2), Some((nine.clone(), 3, 3)));
        // 6×6 缩到上限 2 是 3 倍，变成 2×2；每个像素是左上那 3×3 格的平均
        let big: Vec<u8> = (0..36).flat_map(|i| [i, i, i, 255]).collect();
        let (out, w, h) = downscale(&big, 6, 6, 2).unwrap();
        assert_eq!((w, h), (2, 2));
        // 左上 3×3 是 0、1、2、6、7、8、12、13、14，平均 7
        assert_eq!(&out[..4], &[7, 7, 7, 255]);
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(downscale(&src, 0, 2, 1), None);
        assert_eq!(downscale(&src, 2, 3, 1), None);
        assert_eq!(downscale(&[], 0, 0, 1), None);
    }

    #[test]
    fn png_round_trips_through_pixels() {
        let src: Vec<u8> = (0..16).map(|i| i * 16).collect();
        let png = encode_png(&src, 2, 2).unwrap();
        assert!(png.starts_with(PNG_SIGNATURE));
        assert_eq!(decode_png(&png), Some((src, 2, 2)));
        assert_eq!(decode_png(b"not a png"), None);
        assert_eq!(decode_png(PNG_SIGNATURE), None);
        assert_eq!(
            encode_png(&[0; 8], 2, 2),
            None,
            "像素数量与尺寸不符时编不出来"
        );
    }

    #[test]
    fn prepare_shrinks_a_screenshot() {
        let src = vec![200u8; 300 * 120 * RGBA];
        let captured = encode_png(&src, 300, 120).unwrap();
        let prepared = prepare(&captured, 128).unwrap();
        let (rgba, width, height) = decode_png(&prepared).unwrap();
        assert_eq!((width, height), (150, 60));
        assert_eq!(rgba, vec![200; 150 * 60 * RGBA]);
        // 已经够小的原样保留
        let small = encode_png(&src[..300 * 120 * RGBA / 25], 60, 24).unwrap();
        let (_, width, height) = decode_png(&prepare(&small, 128).unwrap()).unwrap();
        assert_eq!((width, height), (60, 24));
        assert_eq!(prepare(b"\x89PNG\r\n\x1a\nbroken", 128), None);
        assert_eq!(prepare(b"jpeg", 128), None);
    }

    #[test]
    fn request_carries_the_image_as_a_data_url() {
        let png = encode_png(&[1, 2, 3, 255], 1, 1).unwrap();
        let body = request_body("vision", "提示词", Task::Look.prompt(), &png);
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["model"], serde_json::json!("vision"));
        assert_eq!(value["stream"], serde_json::json!(false));
        let content = &value["messages"][1]["content"];
        assert_eq!(content[0]["type"], serde_json::json!("text"));
        assert_eq!(content[0]["text"], serde_json::json!(Task::Look.prompt()));
        let url = content[1]["image_url"]["url"].as_str().unwrap();
        let encoded = url
            .strip_prefix("data:image/png;base64,")
            .expect("不是 data URL");
        assert_eq!(content[1]["type"], serde_json::json!("image_url"));
        assert_ne!(encoded, "");
        assert!(!encoded.contains('\n'));
        assert_eq!(value["messages"][0]["content"], serde_json::json!("提示词"));
    }
}
