//! Jupyter Notebook（`.ipynb`，nbformat v4）的数据模型、解析与输出整理。
//!
//! 本 crate 只处理数据，不含界面，也不依赖 `winc-app`：
//!
//! - [`parse_notebook`] 把 `.ipynb` 文本解析成 [`Notebook`]（[`model`]）；
//! - [`render_output`] 按 MIME 优先级把一格输出整理成可直接绘制的内容（[`output`]）；
//! - [`parse_ansi`] 把终端输出里的 ANSI 颜色序列解析成带样式的文本（[`ansi`]）；
//! - [`base64`] 解码内嵌图片的 base64 数据（包括 `data:` 前缀）。
//!
//! 解析保留每格和笔记本顶层的未知字段（[`Notebook::extra`]、[`Cell::extra`]）以及
//! [`Output::Unknown`]，为以后原样写回留出余地。JSON 读写复用 `winc-config` 的
//! [`winc_config::Json`]：键按字典序排列，数字统一用 `f64` 表示。

pub mod ansi;
pub mod base64;
pub mod model;
pub mod output;
pub mod parse;
pub mod write;

pub use ansi::{AnsiColor, AnsiSpan, AnsiStyle, StyledLine, StyledText, parse_ansi, strip_ansi};
pub use base64::{Base64Error, decode as decode_base64};
pub use model::{Cell, CellKind, MimeBundle, Notebook, Output, StreamName};
pub use output::{
    Content, ImageMime, Rendered, choose_mime, html_to_markdown, render_bundle, render_output,
    text_plain,
};
pub use parse::{Limits, NotebookError, parse_notebook};
pub use write::{new_code_cell, new_markdown_cell, stream_output};
