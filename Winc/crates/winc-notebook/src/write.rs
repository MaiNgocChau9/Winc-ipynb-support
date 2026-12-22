//! 把 [`Notebook`] 写回 nbformat v4 的 JSON 文本。
//!
//! 与 [`crate::parse`] 对应：解析时保留在 `extra` 里的未知字段原样写回；`source`、`text` 按 Jupyter
//! 的写法拆成按行分隔的字符串数组（只有一行时写成单个字符串）。

use std::collections::BTreeMap;

use winc_config::Json;

use crate::model::{Cell, CellKind, MimeBundle, Notebook, Output, StreamName};

/// 把文本拆成 Jupyter 的 `source`/`text` 写法：按行拆开，每行（最后一行除外）以 `\n` 结尾；
/// 只有一行且不含换行时直接写成字符串。
fn lines_json(text: &str) -> Json {
    if !text.contains('\n') {
        return Json::String(text.to_owned());
    }
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(at) => {
                lines.push(Json::String(rest[..=at].to_owned()));
                rest = &rest[at + 1..];
            }
            None => {
                lines.push(Json::String(rest.to_owned()));
                rest = "";
            }
        }
    }
    Json::Array(lines)
}

/// 把 MIME 包写成对象：键为 MIME 类型，值原样写出。
fn bundle_json(bundle: &MimeBundle) -> Json {
    Json::Object(
        bundle
            .iter()
            .map(|(mime, value)| (mime.to_owned(), value.clone()))
            .collect(),
    )
}

/// 写出一个输出。
fn output_json(output: &Output) -> Json {
    let mut map = BTreeMap::new();
    match output {
        Output::Stream { name, text } => {
            map.insert("output_type".to_owned(), Json::String("stream".to_owned()));
            map.insert("name".to_owned(), Json::String(name.as_str().to_owned()));
            map.insert("text".to_owned(), lines_json(text));
        }
        Output::DisplayData { data, metadata } => {
            map.insert(
                "output_type".to_owned(),
                Json::String("display_data".to_owned()),
            );
            map.insert("data".to_owned(), bundle_json(data));
            map.insert("metadata".to_owned(), metadata.clone());
        }
        Output::ExecuteResult {
            execution_count,
            data,
            metadata,
        } => {
            map.insert(
                "output_type".to_owned(),
                Json::String("execute_result".to_owned()),
            );
            map.insert(
                "execution_count".to_owned(),
                execution_count.map_or(Json::Null, |n| Json::Number(n as f64)),
            );
            map.insert("data".to_owned(), bundle_json(data));
            map.insert("metadata".to_owned(), metadata.clone());
        }
        Output::Error {
            ename,
            evalue,
            traceback,
        } => {
            map.insert("output_type".to_owned(), Json::String("error".to_owned()));
            map.insert("ename".to_owned(), Json::String(ename.clone()));
            map.insert("evalue".to_owned(), Json::String(evalue.clone()));
            map.insert(
                "traceback".to_owned(),
                Json::Array(traceback.iter().cloned().map(Json::String).collect()),
            );
        }
        Output::Unknown(raw) => return raw.clone(),
    }
    Json::Object(map)
}

/// 写出一个单元格。
fn cell_json(cell: &Cell) -> Json {
    let mut map: BTreeMap<String, Json> = cell.extra.clone();
    map.insert(
        "cell_type".to_owned(),
        Json::String(cell.kind.as_str().to_owned()),
    );
    if let Some(id) = &cell.id {
        map.insert("id".to_owned(), Json::String(id.clone()));
    }
    map.insert("source".to_owned(), lines_json(&cell.source));
    map.insert("metadata".to_owned(), cell.metadata.clone());
    if !cell.attachments.is_empty() {
        map.insert(
            "attachments".to_owned(),
            Json::Object(
                cell.attachments
                    .iter()
                    .map(|(name, bundle)| (name.clone(), bundle_json(bundle)))
                    .collect(),
            ),
        );
    }
    if cell.kind.is_code() {
        map.insert(
            "execution_count".to_owned(),
            cell.execution_count
                .map_or(Json::Null, |n| Json::Number(n as f64)),
        );
        map.insert(
            "outputs".to_owned(),
            Json::Array(cell.outputs.iter().map(output_json).collect()),
        );
    }
    Json::Object(map)
}

impl Notebook {
    /// 转成 nbformat v4 的 JSON 值；未知字段写回原位。
    pub fn to_json(&self) -> Json {
        let mut map: BTreeMap<String, Json> = self.extra.clone();
        map.insert(
            "nbformat".to_owned(),
            Json::Number(f64::from(self.nbformat)),
        );
        map.insert(
            "nbformat_minor".to_owned(),
            Json::Number(f64::from(self.nbformat_minor)),
        );
        map.insert("metadata".to_owned(), self.metadata.clone());
        map.insert(
            "cells".to_owned(),
            Json::Array(self.cells.iter().map(cell_json).collect()),
        );
        Json::Object(map)
    }

    /// 写成多行 JSON 文本，末尾带换行。
    pub fn to_text(&self) -> String {
        let mut text = self.to_json().write(0);
        text.push('\n');
        text
    }

    /// 修改第 `index` 个单元格的源码，返回是否成功。
    pub fn set_source(&mut self, index: usize, source: impl Into<String>) -> bool {
        match self.cells.get_mut(index) {
            Some(cell) => {
                cell.source = source.into();
                true
            }
            None => false,
        }
    }

    /// 修改第 `index` 个代码单元格输出和执行序号（执行前先清空旧输出），返回是否成功。
    pub fn set_outputs(
        &mut self,
        index: usize,
        execution_count: Option<i64>,
        outputs: Vec<Output>,
    ) -> bool {
        match self.cells.get_mut(index) {
            Some(cell) if cell.kind.is_code() => {
                cell.execution_count = execution_count;
                cell.outputs = outputs;
                cell.outputs_truncated = false;
                true
            }
            _ => false,
        }
    }

    /// 在 `at` 处插入一个单元格（0 到 `cells.len()`），返回其序号；越界时插在末尾。
    pub fn insert_cell(&mut self, at: usize, cell: Cell) -> usize {
        let at = at.min(self.cells.len());
        self.cells.insert(at, cell);
        at
    }

    /// 删除第 `index` 个单元格，返回被删除的单元格；越界时返回 `None`。
    pub fn remove_cell(&mut self, index: usize) -> Option<Cell> {
        (index < self.cells.len()).then(|| self.cells.remove(index))
    }
}

/// 新建一个空代码单元格（没有 id，没有输出）。
pub fn new_code_cell() -> Cell {
    Cell {
        id: None,
        kind: CellKind::Code,
        source: String::new(),
        execution_count: None,
        outputs: Vec::new(),
        outputs_truncated: false,
        metadata: Json::Object(BTreeMap::new()),
        attachments: BTreeMap::new(),
        extra: BTreeMap::new(),
    }
}

/// 新建一个空 Markdown 单元格。
pub fn new_markdown_cell() -> Cell {
    Cell {
        id: None,
        kind: CellKind::Markdown,
        source: String::new(),
        execution_count: None,
        outputs: Vec::new(),
        outputs_truncated: false,
        metadata: Json::Object(BTreeMap::new()),
        attachments: BTreeMap::new(),
        extra: BTreeMap::new(),
    }
}

/// 由流名字构造流输出（执行时收集的 stdout/stderr）。
pub fn stream_output(name: StreamName, text: String) -> Output {
    Output::Stream { name, text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, parse_notebook};

    #[test]
    fn writes_and_parses_back() {
        let text = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "id": "abc",
   "metadata": {},
   "source": ["# Title\n", "body"]
  },
  {
   "cell_type": "code",
   "execution_count": 2,
   "metadata": {"collapsed": true},
   "outputs": [
    {"output_type": "stream", "name": "stdout", "text": ["hi\n"]},
    {"output_type": "execute_result", "execution_count": 2,
     "data": {"text/plain": "3"}, "metadata": {}}
   ],
   "source": "1 + 2"
  }
 ],
 "metadata": {"kernelspec": {"name": "python3", "display_name": "Python 3", "language": "python"}},
 "nbformat": 4,
 "nbformat_minor": 5,
 "custom": {"keep": true}
}"##;
        let notebook = parse_notebook(text, &Limits::default()).expect("parse");
        let written = notebook.to_text();
        let back = parse_notebook(&written, &Limits::default()).expect("reparse");
        assert_eq!(notebook, back);
        assert!(written.contains("\"keep\": true"));
        assert!(written.contains("\"# Title\\n\""));
        assert!(written.contains("\"body\""));
    }

    #[test]
    fn mutates_cells() {
        let mut notebook = parse_notebook(
            r#"{"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}"#,
            &Limits::default(),
        )
        .expect("parse");
        let at = notebook.insert_cell(0, new_code_cell());
        assert_eq!(at, 0);
        assert!(notebook.set_source(0, "x = 1"));
        assert!(notebook.set_outputs(
            0,
            Some(1),
            vec![stream_output(StreamName::Stdout, "ok\n".to_owned())]
        ));
        let back = parse_notebook(&notebook.to_text(), &Limits::default()).expect("reparse");
        assert_eq!(back.cells[0].source, "x = 1");
        assert_eq!(back.cells[0].execution_count, Some(1));
        assert_eq!(back.cells[0].outputs.len(), 1);
        assert!(notebook.remove_cell(0).is_some());
        assert!(notebook.cells.is_empty());
    }
}
