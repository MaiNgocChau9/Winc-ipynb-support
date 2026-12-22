//! 把一条 [`Output`] 或一个 MIME 包整理成界面可以直接绘制的内容。
//!
//! 选择 MIME 的优先级固定为：`image/svg+xml` > `image/png` > `image/jpeg` >
//! `image/gif` > `image/webp` > `text/html` > `text/markdown` > `application/json` >
//! `text/plain`。图片解码失败或超过 [`Limits::max_image_bytes`] 时退回下一种 MIME；
//! 文本类内容超过 [`Limits::max_output_chars`] 时截断并置 `truncated`。

use winc_config::Json;
use winc_preview::markdown::from_html::from_html;

use crate::ansi::{StyledText, parse_ansi};
use crate::base64;
use crate::model::{MimeBundle, Output};
use crate::parse::Limits;

/// 支持的位图图片类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMime {
    /// PNG（`image/png`）。
    Png,
    /// JPEG（`image/jpeg`）。
    Jpeg,
    /// GIF（`image/gif`）。
    Gif,
    /// WebP（`image/webp`）。
    WebP,
}

impl ImageMime {
    /// 从 MIME 类型字符串识别位图类型。
    pub fn parse(mime: &str) -> Option<Self> {
        match mime {
            "image/png" => Some(ImageMime::Png),
            "image/jpeg" => Some(ImageMime::Jpeg),
            "image/gif" => Some(ImageMime::Gif),
            "image/webp" => Some(ImageMime::WebP),
            _ => None,
        }
    }

    /// 标准 MIME 类型字符串。
    pub fn mime(self) -> &'static str {
        match self {
            ImageMime::Png => "image/png",
            ImageMime::Jpeg => "image/jpeg",
            ImageMime::Gif => "image/gif",
            ImageMime::WebP => "image/webp",
        }
    }
}

/// 整理好的输出内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// 位图图片，`data` 是解码后的原始文件字节（PNG/JPEG/GIF/WebP）。
    Image {
        /// 图片类型。
        mime: ImageMime,
        /// 解码后的字节。
        data: Vec<u8>,
    },
    /// SVG 图片的文本。
    Svg(String),
    /// HTML 输出（如 pandas 表格）转换成的 Markdown，可直接交给排版引擎。
    Html {
        /// 由 HTML 转换出的 Markdown 文本。
        markdown: String,
    },
    /// Markdown 文本。
    Markdown(String),
    /// 格式化好（多行缩进）的 JSON 文本。
    Json(String),
    /// 带 ANSI 样式的文本（流输出、`text/plain`、错误回溯等）。
    Text(StyledText),
    /// 没有可显示的内容：输出为空，或唯一的数据（例如过大的图片）被舍弃。
    Empty,
}

/// 整理后的输出以及是否发生了截断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// 要显示的内容。
    pub content: Content,
    /// 是否因为超过上限而截断了文本或舍弃了过大的图片。
    pub truncated: bool,
}

impl Rendered {
    /// 是否没有可显示的内容。
    pub fn is_empty(&self) -> bool {
        match &self.content {
            Content::Empty => true,
            Content::Text(text) => text.is_empty(),
            Content::Svg(text) | Content::Markdown(text) | Content::Json(text) => text.is_empty(),
            Content::Html { markdown } => markdown.trim().is_empty(),
            Content::Image { data, .. } => data.is_empty(),
        }
    }
}

/// 输出中各种 MIME 类型的优先级（从高到低）。
const PRIORITY: [&str; 9] = [
    "image/svg+xml",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "text/html",
    "text/markdown",
    "application/json",
    "text/plain",
];

/// 返回 MIME 包里优先级最高、且存在的 MIME 类型；包为空时返回 `None`。
///
/// 只认识 [`PRIORITY`] 里的类型；都不存在但包不为空时返回文件顺序里的第一个类型。
pub fn choose_mime(bundle: &MimeBundle) -> Option<&str> {
    for mime in PRIORITY {
        if bundle.contains(mime) {
            return Some(mime);
        }
    }
    bundle.iter().next().map(|(mime, _)| mime)
}

/// 把 JSON 值当作多行文本读取：字符串原样返回，字符串数组拼接，其他值写成紧凑 JSON。
pub fn text_plain(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        Json::Array(items) if items.iter().all(|item| matches!(item, Json::String(_))) => {
            let mut out = String::new();
            for item in items {
                if let Json::String(part) = item {
                    out.push_str(part);
                }
            }
            out
        }
        other => other.compact(),
    }
}

/// 把 HTML 片段（例如 pandas 的 `DataFrame` 表格）转换成 Markdown 文本。
///
/// 表格转成 Markdown 管道表格，其余标签按 `winc-preview` 的通用规则转换。
pub fn html_to_markdown(html: &str) -> String {
    from_html(html).text
}

/// 保留 `text` 的前 `max_chars` 个字符，返回截断后的文本和是否发生了截断。
fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    match text.char_indices().nth(max_chars) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// 整理一个 MIME 包（`display_data`、`execute_result` 的数据，或 Markdown 附件）。
///
/// 按 [`PRIORITY`] 依次尝试；位图解码失败、为空或超过 [`Limits::max_image_bytes`] 时
/// 继续尝试下一种 MIME。所有候选都不可用时返回 [`Content::Empty`]。
pub fn render_bundle(bundle: &MimeBundle, limits: &Limits) -> Rendered {
    if bundle.is_empty() {
        return Rendered {
            content: Content::Empty,
            truncated: false,
        };
    }
    let mut truncated = false;
    // 先按优先级检查认识的 MIME，再看有没有不认识的类型可以按文本兜底。
    for &mime in &PRIORITY {
        let Some(value) = bundle.get(mime) else {
            continue;
        };
        match mime {
            "image/svg+xml" => {
                let (svg, cut) = truncate_chars(&text_plain(value), limits.max_output_chars);
                truncated |= cut;
                if svg.trim().is_empty() {
                    continue;
                }
                return Rendered {
                    content: Content::Svg(svg),
                    truncated,
                };
            }
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" => {
                let Some(image_mime) = ImageMime::parse(mime) else {
                    continue;
                };
                let encoded = text_plain(value);
                match base64::decode(&encoded, limits.max_image_bytes) {
                    Ok(data) if !data.is_empty() => {
                        return Rendered {
                            content: Content::Image {
                                mime: image_mime,
                                data,
                            },
                            truncated,
                        };
                    }
                    Ok(_) => continue,
                    Err(base64::Base64Error::TooLarge { .. }) => {
                        truncated = true;
                        continue;
                    }
                    Err(_) => continue,
                }
            }
            "text/html" => {
                let (html, cut) = truncate_chars(&text_plain(value), limits.max_output_chars);
                truncated |= cut;
                let converted = from_html(&html);
                if converted.text.trim().is_empty() {
                    if converted.plain.trim().is_empty() {
                        continue;
                    }
                    return Rendered {
                        content: Content::Text(StyledText::plain(&converted.plain)),
                        truncated,
                    };
                }
                return Rendered {
                    content: Content::Html {
                        markdown: converted.text,
                    },
                    truncated,
                };
            }
            "text/markdown" => {
                let (text, cut) = truncate_chars(&text_plain(value), limits.max_output_chars);
                truncated |= cut;
                if text.trim().is_empty() {
                    continue;
                }
                return Rendered {
                    content: Content::Markdown(text),
                    truncated,
                };
            }
            "application/json" => {
                let pretty = match value {
                    Json::String(text) => match Json::parse(text) {
                        Some(parsed) => parsed.write(0),
                        None => text.clone(),
                    },
                    other => other.write(0),
                };
                let (text, cut) = truncate_chars(&pretty, limits.max_output_chars);
                truncated |= cut;
                if text.trim().is_empty() {
                    continue;
                }
                return Rendered {
                    content: Content::Json(text),
                    truncated,
                };
            }
            "text/plain" => {
                let (raw, cut) = truncate_chars(&text_plain(value), limits.max_output_chars);
                truncated |= cut;
                if raw.trim().is_empty() {
                    continue;
                }
                let mut styled = parse_ansi(&raw);
                truncated |= styled.truncate(limits.max_output_chars);
                return Rendered {
                    content: Content::Text(styled),
                    truncated,
                };
            }
            _ => {}
        }
    }
    // 没有认识的类型：把第一个条目的值按纯文本显示。认识但不可用的类型（例如过大的图片）不在此列。
    if !PRIORITY.iter().any(|mime| bundle.contains(mime))
        && let Some((_, value)) = bundle.iter().next()
    {
        let (raw, cut) = truncate_chars(&text_plain(value), limits.max_output_chars);
        truncated |= cut;
        if !raw.trim().is_empty() {
            let mut styled = parse_ansi(&raw);
            truncated |= styled.truncate(limits.max_output_chars);
            return Rendered {
                content: Content::Text(styled),
                truncated,
            };
        }
    }
    Rendered {
        content: Content::Empty,
        truncated,
    }
}

/// 整理一条输出。
///
/// - 流输出、错误回溯和 `text/plain` 解析 ANSI 颜色后按 [`Content::Text`] 返回；
/// - `display_data` 与 `execute_result` 交给 [`render_bundle`]；
/// - 不认识的输出类型把原始 JSON 格式化后作为 [`Content::Json`] 返回。
pub fn render_output(output: &Output, limits: &Limits) -> Rendered {
    match output {
        Output::Stream { text, .. } => {
            let mut styled = parse_ansi(text);
            let truncated = styled.truncate(limits.max_output_chars);
            Rendered {
                content: Content::Text(styled),
                truncated,
            }
        }
        Output::DisplayData { data, .. } | Output::ExecuteResult { data, .. } => {
            render_bundle(data, limits)
        }
        Output::Error {
            ename,
            evalue,
            traceback,
        } => {
            let mut styled = if traceback.is_empty() {
                let mut text = String::new();
                text.push_str(ename);
                if !evalue.is_empty() {
                    text.push_str(": ");
                    text.push_str(evalue);
                }
                parse_ansi(&text)
            } else {
                parse_ansi(&traceback.join("\n"))
            };
            let truncated = styled.truncate(limits.max_output_chars);
            Rendered {
                content: Content::Text(styled),
                truncated,
            }
        }
        Output::Unknown(raw) => {
            let pretty = raw.write(0);
            let (text, truncated) = truncate_chars(&pretty, limits.max_output_chars);
            Rendered {
                content: Content::Json(text),
                truncated,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StreamName;
    use crate::parse::parse_notebook;

    const ONE_PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn bundle(entries: &[(&str, &str)]) -> MimeBundle {
        MimeBundle::new(
            entries
                .iter()
                .map(|(mime, value)| ((*mime).to_owned(), Json::String((*value).to_owned())))
                .collect(),
        )
    }

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn chooses_mime_by_priority() {
        let all = bundle(&[
            ("text/plain", "plain"),
            ("application/json", "{}"),
            ("text/markdown", "**md**"),
            ("text/html", "<b>html</b>"),
            ("image/jpeg", "AA=="),
            ("image/png", "AA=="),
            ("image/svg+xml", "<svg/>"),
        ]);
        assert_eq!(choose_mime(&all), Some("image/svg+xml"));
        let all = bundle(&[
            ("text/plain", "plain"),
            ("application/json", "{}"),
            ("text/markdown", "**md**"),
            ("text/html", "<b>html</b>"),
            ("image/jpeg", "AA=="),
            ("image/png", "AA=="),
        ]);
        assert_eq!(choose_mime(&all), Some("image/png"));
        let text = bundle(&[("text/plain", "plain"), ("application/json", "{}")]);
        assert_eq!(choose_mime(&text), Some("application/json"));
        assert_eq!(
            choose_mime(&bundle(&[("text/plain", "plain")])),
            Some("text/plain")
        );
        assert_eq!(
            choose_mime(&bundle(&[("application/x-custom", "x")])),
            Some("application/x-custom")
        );
        assert_eq!(choose_mime(&MimeBundle::default()), None);
    }

    #[test]
    fn renders_svg_and_raster_images() {
        let rendered = render_bundle(&bundle(&[("image/svg+xml", "<svg></svg>")]), &limits());
        assert_eq!(rendered.content, Content::Svg("<svg></svg>".into()));
        assert!(!rendered.truncated);

        let rendered = render_bundle(&bundle(&[("image/png", ONE_PIXEL_PNG)]), &limits());
        match rendered.content {
            Content::Image { mime, data } => {
                assert_eq!(mime, ImageMime::Png);
                assert!(data.starts_with(&[0x89, b'P', b'N', b'G']));
            }
            other => panic!("expected image, got {other:?}"),
        }
        assert!(!rendered.truncated);
    }

    #[test]
    fn image_falls_back_when_too_large_or_invalid() {
        let data = bundle(&[("image/png", ONE_PIXEL_PNG), ("text/plain", "fallback")]);
        let small = Limits {
            max_image_bytes: 8,
            ..Limits::default()
        };
        let rendered = render_bundle(&data, &small);
        assert!(rendered.truncated);
        match rendered.content {
            Content::Text(text) => assert_eq!(text.to_plain(), "fallback"),
            other => panic!("expected text fallback, got {other:?}"),
        }

        let invalid = bundle(&[("image/png", "not base64!"), ("text/plain", "fallback")]);
        let rendered = render_bundle(&invalid, &limits());
        assert!(!rendered.truncated);
        match rendered.content {
            Content::Text(text) => assert_eq!(text.to_plain(), "fallback"),
            other => panic!("expected text fallback, got {other:?}"),
        }

        let only = bundle(&[("image/png", ONE_PIXEL_PNG)]);
        let rendered = render_bundle(&only, &small);
        assert!(rendered.truncated);
        assert_eq!(rendered.content, Content::Empty);
    }

    #[test]
    fn renders_html_as_markdown_table() {
        let html = "<table><thead><tr><th>a</th><th>b</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table>";
        let rendered = render_bundle(&bundle(&[("text/html", html)]), &limits());
        match rendered.content {
            Content::Html { markdown } => {
                assert!(markdown.contains('a') && markdown.contains('b'));
                assert!(markdown.contains('1') && markdown.contains('2'));
                assert!(
                    markdown.contains("---"),
                    "table should become markdown: {markdown}"
                );
            }
            other => panic!("expected html, got {other:?}"),
        }
        // HTML 优先于 text/plain。
        let both = bundle(&[
            ("text/plain", "plain"),
            ("text/html", "<p>hello <b>world</b></p>"),
        ]);
        let rendered = render_bundle(&both, &limits());
        assert!(
            matches!(rendered.content, Content::Html { markdown } if markdown.contains("hello"))
        );
    }

    #[test]
    fn renders_markdown_and_json() {
        let rendered = render_bundle(&bundle(&[("text/markdown", "**bold**")]), &limits());
        assert_eq!(rendered.content, Content::Markdown("**bold**".into()));

        let json_value = Json::object([
            ("b", Json::Number(2.0)),
            ("a", Json::Array(vec![Json::Bool(true)])),
        ]);
        let data = MimeBundle::new(vec![("application/json".into(), json_value)]);
        let rendered = render_bundle(&data, &limits());
        match rendered.content {
            Content::Json(text) => {
                assert!(text.contains("\"a\": ["));
                assert!(text.contains("true"));
                assert!(text.contains("\"b\": 2"));
            }
            other => panic!("expected json, got {other:?}"),
        }

        // 字符串形式的 application/json 也会被格式化。
        let rendered = render_bundle(&bundle(&[("application/json", "{\"k\":1}")]), &limits());
        assert!(matches!(rendered.content, Content::Json(text) if text.contains("\"k\": 1")));
    }

    #[test]
    fn renders_plain_text_with_ansi_and_truncation() {
        let data = bundle(&[("text/plain", "\u{1b}[31mred\u{1b}[0m and plain")]);
        let rendered = render_bundle(&data, &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "red and plain");
        assert_eq!(
            text.lines[0].spans[0].style.fg,
            Some(crate::AnsiColor::Indexed(1))
        );

        let long = "x".repeat(50);
        let limits = Limits {
            max_output_chars: 10,
            ..Limits::default()
        };
        let rendered = render_bundle(&bundle(&[("text/plain", &long)]), &limits);
        assert!(rendered.truncated);
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "xxxxxxxxxx");
    }

    #[test]
    fn renders_stream_execute_and_error_outputs() {
        let stream = Output::Stream {
            name: StreamName::Stderr,
            text: "warn\n".into(),
        };
        let rendered = render_output(&stream, &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "warn\n");

        let error = Output::Error {
            ename: "ZeroDivisionError".into(),
            evalue: "division by zero".into(),
            traceback: vec![
                "\u{1b}[31mZeroDivisionError\u{1b}[0m".into(),
                "  1/0".into(),
            ],
        };
        let rendered = render_output(&error, &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "ZeroDivisionError\n  1/0");
        let error = Output::Error {
            ename: "ValueError".into(),
            evalue: "bad".into(),
            traceback: vec![],
        };
        let rendered = render_output(&error, &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "ValueError: bad");

        let unknown = Output::Unknown(Json::object([(
            "output_type",
            Json::String("mystery".into()),
        )]));
        let rendered = render_output(&unknown, &limits());
        assert!(matches!(rendered.content, Content::Json(text) if text.contains("mystery")));
    }

    #[test]
    fn renders_bundle_values_as_arrays_and_json_objects() {
        let entries = vec![(
            "text/plain".to_owned(),
            Json::Array(vec![
                Json::String("line1\n".into()),
                Json::String("line2".into()),
            ]),
        )];
        let rendered = render_bundle(&MimeBundle::new(entries), &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "line1\nline2");

        // 非文本的 text/plain 值按紧凑 JSON 显示。
        let entries = vec![("text/plain".to_owned(), Json::Number(42.0))];
        let rendered = render_bundle(&MimeBundle::new(entries), &limits());
        let Content::Text(text) = rendered.content else {
            panic!("expected text");
        };
        assert_eq!(text.to_plain(), "42");
    }

    #[test]
    fn attachments_use_the_same_bundle_renderer() {
        let text = format!(
            r#"{{"nbformat": 4, "cells": [{{"cell_type": "markdown", "metadata": {{}}, "source": "x", "attachments": {{"a.png": {{"image/png": "{ONE_PIXEL_PNG}"}}, "b.svg": {{"image/svg+xml": "<svg/>"}}}}}}]}}"#
        );
        let nb = parse_notebook(&text, &limits()).unwrap();
        let png = render_bundle(nb.cells[0].attachment("a.png").unwrap(), &limits());
        assert!(matches!(
            png.content,
            Content::Image {
                mime: ImageMime::Png,
                ..
            }
        ));
        let svg = render_bundle(nb.cells[0].attachment("b.svg").unwrap(), &limits());
        assert_eq!(svg.content, Content::Svg("<svg/>".into()));
    }

    #[test]
    fn empty_bundles_render_empty() {
        let rendered = render_bundle(&MimeBundle::default(), &limits());
        assert!(rendered.is_empty());
        assert!(!rendered.truncated);
        let rendered = render_bundle(&bundle(&[("text/plain", "  ")]), &limits());
        assert!(rendered.is_empty());
    }
}
