//! 把 `.ipynb` 文本解析成 [`Notebook`]。
//!
//! 解析尽量宽容：`source`/`text` 可以是字符串或字符串数组，旧文件可以没有单元格 `id`，
//! 不认识的单元格类型按 [`CellKind::Unknown`] 保留，不认识的输出按 [`Output::Unknown`]
//! 保留，未知字段收进 `extra`。但文件必须是一个 nbformat 4 的 JSON 对象，否则返回
//! [`NotebookError`]。

use std::collections::BTreeMap;
use std::fmt;

use winc_config::Json;

use crate::model::{Cell, CellKind, MimeBundle, Notebook, Output, StreamName};

/// 解析和绘制输出时使用的安全上限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// 整个 `.ipynb` 文本的最大字节数（解析时检查）。
    pub max_bytes: usize,
    /// 单元格数量上限（解析时检查，超过则报错）。
    pub max_cells: usize,
    /// 单个单元格保留的输出条数上限（解析时检查，多余的舍弃并标记）。
    pub max_outputs: usize,
    /// 单条输出文本的最大字符数（整理输出时检查，多余的截断并标记）。
    pub max_output_chars: usize,
    /// 单张内嵌图片解码后的最大字节数（整理输出时检查，超过则退回下一种 MIME）。
    pub max_image_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        // 上限按界面内存预算取小一些：应用本体已占约 30–40 MB，解析后的笔记本和
        // 排版、图片缓存都要留在这份额度内，避免大笔记本把进程推到 100 MB 以上。
        Self {
            max_bytes: 4 * 1024 * 1024,
            max_cells: 2_000,
            max_outputs: 200,
            max_output_chars: 200_000,
            max_image_bytes: 4 * 1024 * 1024,
        }
    }
}

/// 解析 `.ipynb` 失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotebookError {
    /// 文件超过 [`Limits::max_bytes`]。
    TooLarge {
        /// 实际字节数。
        size: usize,
        /// 允许的最大字节数。
        limit: usize,
    },
    /// 文本不是合法的 JSON。
    InvalidJson,
    /// 顶层不是 JSON 对象。
    NotObject,
    /// 缺少 `nbformat` 字段，或者它不是数字。
    InvalidVersion,
    /// 不是支持的 nbformat 主版本（目前只支持 4）。
    UnsupportedVersion(u32),
    /// 缺少 `cells` 字段，或者它不是数组。
    MissingCells,
    /// 第 `index` 个（从 0 开始）单元格不是 JSON 对象。
    CellNotObject(usize),
    /// 单元格数量超过 [`Limits::max_cells`]。
    TooManyCells {
        /// 文件里的单元格数。
        cells: usize,
        /// 允许的最大数量。
        limit: usize,
    },
}

impl fmt::Display for NotebookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotebookError::TooLarge { size, limit } => {
                write!(
                    f,
                    "notebook is too large: {size} bytes exceeds limit {limit}"
                )
            }
            NotebookError::InvalidJson => f.write_str("notebook is not valid JSON"),
            NotebookError::NotObject => f.write_str("notebook root is not a JSON object"),
            NotebookError::InvalidVersion => f.write_str("notebook has no valid nbformat field"),
            NotebookError::UnsupportedVersion(version) => {
                write!(
                    f,
                    "unsupported nbformat version {version}; only version 4 is supported"
                )
            }
            NotebookError::MissingCells => f.write_str("notebook has no cells array"),
            NotebookError::CellNotObject(index) => {
                write!(f, "cell at index {index} is not a JSON object")
            }
            NotebookError::TooManyCells { cells, limit } => {
                write!(f, "notebook has {cells} cells, exceeding limit {limit}")
            }
        }
    }
}

impl std::error::Error for NotebookError {}

/// 解析 `.ipynb` 文本。
///
/// # Errors
///
/// 文本超过 [`Limits::max_bytes`]、不是合法 JSON、根不是对象、`nbformat` 不是 4、缺少
/// `cells` 数组、某个单元格不是对象，或单元格数量超过 [`Limits::max_cells`] 时返回错误。
pub fn parse_notebook(text: &str, limits: &Limits) -> Result<Notebook, NotebookError> {
    if text.len() > limits.max_bytes {
        return Err(NotebookError::TooLarge {
            size: text.len(),
            limit: limits.max_bytes,
        });
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root = Json::parse(text).ok_or(NotebookError::InvalidJson)?;
    let Json::Object(root) = root else {
        return Err(NotebookError::NotObject);
    };
    let nbformat = match root.get("nbformat") {
        Some(Json::Number(n)) if n.is_finite() => *n,
        _ => return Err(NotebookError::InvalidVersion),
    };
    if nbformat != 4.0 {
        let version = if nbformat.is_finite() && nbformat >= 0.0 && nbformat <= f64::from(u32::MAX)
        {
            nbformat as u32
        } else {
            0
        };
        return Err(NotebookError::UnsupportedVersion(version));
    }
    let nbformat_minor = root
        .get("nbformat_minor")
        .and_then(Json::as_number)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(0, |n| n as u32);
    let metadata = object_or_empty(root.get("metadata"));
    let cells = match root.get("cells") {
        Some(Json::Array(items)) => items,
        _ => return Err(NotebookError::MissingCells),
    };
    if cells.len() > limits.max_cells {
        return Err(NotebookError::TooManyCells {
            cells: cells.len(),
            limit: limits.max_cells,
        });
    }
    let mut parsed = Vec::with_capacity(cells.len());
    for (index, cell) in cells.iter().enumerate() {
        let Json::Object(map) = cell else {
            return Err(NotebookError::CellNotObject(index));
        };
        parsed.push(parse_cell(map, limits));
    }
    let mut extra = BTreeMap::new();
    for (key, value) in root {
        if !matches!(
            key.as_str(),
            "nbformat" | "nbformat_minor" | "metadata" | "cells"
        ) {
            extra.insert(key, value);
        }
    }
    Ok(Notebook {
        nbformat: 4,
        nbformat_minor,
        metadata,
        cells: parsed,
        extra,
    })
}

/// 解析一个单元格对象。
fn parse_cell(map: &BTreeMap<String, Json>, limits: &Limits) -> Cell {
    let kind = match map.get("cell_type").and_then(Json::as_str) {
        Some("markdown") => CellKind::Markdown,
        Some("code") => CellKind::Code,
        Some("raw") => CellKind::Raw,
        Some(other) => CellKind::Unknown(other.to_owned()),
        None => CellKind::Unknown(String::new()),
    };
    let id = map.get("id").and_then(Json::as_str).map(str::to_owned);
    let source = multiline_text(map.get("source"));
    let execution_count = map
        .get("execution_count")
        .and_then(Json::as_number)
        .map(|n| n as i64);
    let metadata = object_or_empty(map.get("metadata"));
    let attachments = match map.get("attachments") {
        Some(Json::Object(entries)) => entries
            .iter()
            .map(|(name, value)| (name.clone(), parse_bundle(value)))
            .collect(),
        _ => BTreeMap::new(),
    };
    let mut outputs = Vec::new();
    let mut outputs_truncated = false;
    if let Some(Json::Array(items)) = map.get("outputs") {
        for item in items {
            if outputs.len() >= limits.max_outputs {
                outputs_truncated = true;
                break;
            }
            outputs.push(parse_output(item));
        }
    }
    let mut extra = BTreeMap::new();
    for (key, value) in map {
        if !matches!(
            key.as_str(),
            "cell_type"
                | "id"
                | "source"
                | "execution_count"
                | "metadata"
                | "attachments"
                | "outputs"
        ) {
            extra.insert(key.clone(), value.clone());
        }
    }
    Cell {
        id,
        kind,
        source,
        execution_count,
        outputs,
        outputs_truncated,
        metadata,
        attachments,
        extra,
    }
}

/// 解析一条输出；不认识的类型原样保留。
fn parse_output(value: &Json) -> Output {
    let Some(map) = value.as_object() else {
        return Output::Unknown(value.clone());
    };
    let text_of = |key: &str| -> String {
        match map.get(key).and_then(Json::as_str) {
            Some(text) => text.to_owned(),
            None => String::new(),
        }
    };
    match map.get("output_type").and_then(Json::as_str) {
        Some("stream") => Output::Stream {
            name: StreamName::parse(&text_of("name")),
            text: multiline_text(map.get("text")),
        },
        Some("display_data") => Output::DisplayData {
            data: map
                .get("data")
                .map_or_else(MimeBundle::default, parse_bundle),
            metadata: object_or_empty(map.get("metadata")),
        },
        Some("execute_result") => Output::ExecuteResult {
            execution_count: map
                .get("execution_count")
                .and_then(Json::as_number)
                .map(|n| n as i64),
            data: map
                .get("data")
                .map_or_else(MimeBundle::default, parse_bundle),
            metadata: object_or_empty(map.get("metadata")),
        },
        Some("error") => Output::Error {
            ename: text_of("ename"),
            evalue: text_of("evalue"),
            traceback: match map.get("traceback") {
                Some(Json::Array(lines)) => lines
                    .iter()
                    .filter_map(Json::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            },
        },
        _ => Output::Unknown(value.clone()),
    }
}

/// 把一个 MIME 数据对象解析成 [`MimeBundle`]；不是对象时得到空包。
fn parse_bundle(value: &Json) -> MimeBundle {
    match value {
        Json::Object(entries) => MimeBundle::from(entries.clone()),
        _ => MimeBundle::default(),
    }
}

/// 取对象的拷贝；缺失或不是对象时得到空对象。
fn object_or_empty(value: Option<&Json>) -> Json {
    match value {
        Some(Json::Object(map)) => Json::Object(map.clone()),
        _ => Json::Object(BTreeMap::new()),
    }
}

/// 读取字符串或字符串数组形式的多行文本（`source`、`text`）：数组各元素直接拼接，
/// 文件里每行自带的换行原样保留。缺失或类型不符时得到空串。
fn multiline_text(value: Option<&Json>) -> String {
    match value {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(items)) => {
            let mut out = String::new();
            for item in items {
                if let Json::String(part) = item {
                    out.push_str(part);
                }
            }
            out
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn parses_sample_notebook() {
        let text = r##"{
          "nbformat": 4,
          "nbformat_minor": 5,
          "metadata": {
            "kernelspec": {"display_name": "Python 3 (ipykernel)", "language": "python", "name": "python3"},
            "language_info": {"name": "python", "version": "3.11.9"}
          },
          "cells": [
            {"cell_type": "markdown", "id": "intro", "metadata": {}, "source": ["# Title\n", "text"]},
            {"cell_type": "code", "execution_count": 3, "metadata": {"collapsed": true},
             "source": "print(1)", "outputs": [
               {"output_type": "stream", "name": "stdout", "text": ["1\n"]},
               {"output_type": "execute_result", "execution_count": 3, "data": {"text/plain": "1"}, "metadata": {}},
               {"output_type": "display_data", "data": {"image/png": "Zm9v"}, "metadata": {}},
               {"output_type": "error", "ename": "E", "evalue": "bad", "traceback": ["\u001b[31mE\u001b[0m", "bad"]}
             ]},
            {"cell_type": "raw", "metadata": {}, "source": "raw text"},
            {"cell_type": "weird", "metadata": {}, "source": "?"}
          ]
        }"##;
        let nb = parse_notebook(text, &limits()).unwrap();
        assert_eq!(nb.nbformat, 4);
        assert_eq!(nb.nbformat_minor, 5);
        assert_eq!(nb.language(), "python");
        assert_eq!(nb.kernel_name(), Some("python3"));
        assert_eq!(nb.kernel_display_name(), Some("Python 3 (ipykernel)"));
        assert_eq!(nb.language_version(), Some("3.11.9"));
        assert_eq!(nb.cells.len(), 4);

        let md = &nb.cells[0];
        assert_eq!(md.kind, CellKind::Markdown);
        assert_eq!(md.id.as_deref(), Some("intro"));
        assert_eq!(md.source, "# Title\ntext");
        assert!(md.outputs.is_empty());

        let code = &nb.cells[1];
        assert_eq!(code.kind, CellKind::Code);
        assert_eq!(code.execution_count, Some(3));
        assert!(code.is_collapsed());
        assert_eq!(code.source, "print(1)");
        assert_eq!(code.outputs.len(), 4);
        assert!(
            matches!(&code.outputs[0], Output::Stream { name: StreamName::Stdout, text } if text == "1\n")
        );
        assert!(
            matches!(&code.outputs[1], Output::ExecuteResult { execution_count: Some(3), data, .. } if data.get("text/plain") == Some(&Json::String("1".into())))
        );
        assert!(
            matches!(&code.outputs[2], Output::DisplayData { data, .. } if data.get("image/png") == Some(&Json::String("Zm9v".into())))
        );
        assert!(
            matches!(&code.outputs[3], Output::Error { ename, evalue, traceback } if ename == "E" && evalue == "bad" && traceback.len() == 2)
        );

        assert_eq!(nb.cells[2].kind, CellKind::Raw);
        assert_eq!(nb.cells[2].source, "raw text");
        assert_eq!(nb.cells[3].kind, CellKind::Unknown("weird".into()));
    }

    #[test]
    fn tolerates_missing_optional_fields() {
        let text = r#"{"nbformat": 4, "cells": [{"cell_type": "code"}, {"source": "x"}]}"#;
        let nb = parse_notebook(text, &limits()).unwrap();
        assert_eq!(nb.nbformat_minor, 0);
        assert_eq!(nb.language(), "python");
        assert_eq!(nb.cells[0].source, "");
        assert_eq!(nb.cells[0].metadata, Json::Object(BTreeMap::new()));
        assert_eq!(nb.cells[1].kind, CellKind::Unknown(String::new()));
    }

    #[test]
    fn keeps_unknown_fields_outputs_and_attachments() {
        let text = r##"{
          "nbformat": 4, "nbformat_minor": 4, "custom_top": {"a": [1, 2]},
          "metadata": {"language_info": {"name": "r"}},
          "cells": [{
            "cell_type": "markdown", "metadata": {},
            "source": "![x](a.png)",
            "attachments": {"a.png": {"image/png": "Zm9v"}},
            "custom_cell": true,
            "outputs": [{"output_type": "mystery", "x": 1}, "not an object"]
          }]
        }"##;
        let nb = parse_notebook(text, &limits()).unwrap();
        assert_eq!(nb.language(), "r");
        assert!(nb.extra.contains_key("custom_top"));
        let cell = &nb.cells[0];
        assert!(cell.extra.get("custom_cell").and_then(Json::as_bool) == Some(true));
        assert!(cell.attachments.contains_key("a.png"));
        assert_eq!(cell.outputs.len(), 2);
        assert!(
            matches!(&cell.outputs[0], Output::Unknown(v) if v.get("output_type").and_then(Json::as_str) == Some("mystery"))
        );
        assert!(
            matches!(&cell.outputs[1], Output::Unknown(Json::String(s)) if s == "not an object")
        );
    }

    #[test]
    fn limits_outputs_and_cells() {
        let text = r#"{"nbformat": 4, "cells": [
            {"cell_type": "code", "source": "x", "outputs": [
                {"output_type": "stream", "name": "stdout", "text": "1"},
                {"output_type": "stream", "name": "stdout", "text": "2"},
                {"output_type": "stream", "name": "stdout", "text": "3"}
            ]}
        ]}"#;
        let limits = Limits {
            max_outputs: 2,
            ..Limits::default()
        };
        let nb = parse_notebook(text, &limits).unwrap();
        assert_eq!(nb.cells[0].outputs.len(), 2);
        assert!(nb.cells[0].outputs_truncated);

        let limits = Limits {
            max_cells: 0,
            ..Limits::default()
        };
        assert_eq!(
            parse_notebook(text, &limits),
            Err(NotebookError::TooManyCells { cells: 1, limit: 0 })
        );

        let limits = Limits {
            max_bytes: 10,
            ..Limits::default()
        };
        assert!(matches!(
            parse_notebook(text, &limits),
            Err(NotebookError::TooLarge { .. })
        ));
    }

    #[test]
    fn reports_structural_errors() {
        let limits = Limits::default();
        assert_eq!(
            parse_notebook("{", &limits),
            Err(NotebookError::InvalidJson)
        );
        assert_eq!(parse_notebook("[]", &limits), Err(NotebookError::NotObject));
        assert_eq!(
            parse_notebook(r#"{"cells": []}"#, &limits),
            Err(NotebookError::InvalidVersion)
        );
        assert_eq!(
            parse_notebook(r#"{"nbformat": 3, "cells": []}"#, &limits),
            Err(NotebookError::UnsupportedVersion(3))
        );
        assert_eq!(
            parse_notebook(r#"{"nbformat": 4}"#, &limits),
            Err(NotebookError::MissingCells)
        );
        assert_eq!(
            parse_notebook(r#"{"nbformat": 4, "cells": [1]}"#, &limits),
            Err(NotebookError::CellNotObject(0))
        );
        // 错误信息可读。
        let message = NotebookError::UnsupportedVersion(3).to_string();
        assert!(message.contains("nbformat") && message.contains('3'));
    }

    #[test]
    fn strips_bom_and_reads_attachments() {
        let text = "\u{feff}{\"nbformat\": 4, \"cells\": [{\"cell_type\": \"markdown\", \"source\": \"x\", \"metadata\": {}, \"attachments\": {\"a.png\": {\"image/png\": \"Zm9v\"}}}]}";
        let nb = parse_notebook(text, &limits()).unwrap();
        let bundle = nb.cells[0].attachment("a.png").unwrap();
        assert_eq!(bundle.get("image/png"), Some(&Json::String("Zm9v".into())));
        assert!(bundle.contains("image/png"));
        assert_eq!(bundle.len(), 1);
        assert_eq!(bundle.iter().count(), 1);
        assert!(nb.cells[0].attachment("missing").is_none());
    }
}
