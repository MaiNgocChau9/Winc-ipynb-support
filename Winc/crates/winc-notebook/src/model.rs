//! Notebook 的数据模型，对应 nbformat v4 的 JSON 结构（只读视图，但保留未知字段以便写回）。

use std::collections::BTreeMap;

use winc_config::Json;

/// 一格附件的 MIME 包：`(MIME 类型, 值)` 列表，保持文件里的顺序。
///
/// 值通常是 base64 字符串（图片），也可能是字符串数组（按行拆开的长文本）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MimeBundle {
    entries: Vec<(String, Json)>,
}

impl MimeBundle {
    /// 由若干 `(MIME 类型, 值)` 构造；重复的 MIME 类型保留先出现的，后面的忽略。
    pub fn new(entries: Vec<(String, Json)>) -> Self {
        let mut bundle = Self::default();
        for (mime, value) in entries {
            if !bundle.entries.iter().any(|(existing, _)| existing == &mime) {
                bundle.entries.push((mime, value));
            }
        }
        bundle
    }

    /// 按 MIME 类型取值；没有时返回 `None`。
    pub fn get(&self, mime: &str) -> Option<&Json> {
        self.entries
            .iter()
            .find(|(key, _)| key == mime)
            .map(|(_, value)| value)
    }

    /// 是否含有某个 MIME 类型。
    pub fn contains(&self, mime: &str) -> bool {
        self.entries.iter().any(|(key, _)| key == mime)
    }

    /// 按文件里的顺序遍历所有 `(MIME 类型, 值)`。
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Json)> {
        self.entries
            .iter()
            .map(|(mime, value)| (mime.as_str(), value))
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有任何条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl From<BTreeMap<String, Json>> for MimeBundle {
    fn from(map: BTreeMap<String, Json>) -> Self {
        Self::new(map.into_iter().collect())
    }
}

/// 一格的类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellKind {
    /// Markdown 单元格。
    Markdown,
    /// 代码单元格。
    Code,
    /// 原始文本单元格（不渲染）。
    Raw,
    /// 不认识的 `cell_type`，值为原文；按原始文本显示，写回时保留。
    Unknown(String),
}

impl CellKind {
    /// 返回 `cell_type` 字段的字符串形式。
    pub fn as_str(&self) -> &str {
        match self {
            CellKind::Markdown => "markdown",
            CellKind::Code => "code",
            CellKind::Raw => "raw",
            CellKind::Unknown(other) => other,
        }
    }

    /// 是否是代码单元格。
    pub fn is_code(&self) -> bool {
        matches!(self, CellKind::Code)
    }
}

/// 输出流的名字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamName {
    /// 标准输出（`stdout`）。
    Stdout,
    /// 标准错误（`stderr`）。
    Stderr,
    /// 其他名字。
    Other(String),
}

impl StreamName {
    /// 从 `name` 字段解析。
    pub fn parse(name: &str) -> Self {
        match name {
            "stdout" => StreamName::Stdout,
            "stderr" => StreamName::Stderr,
            other => StreamName::Other(other.to_owned()),
        }
    }

    /// 返回 `name` 字段的原始写法。
    pub fn as_str(&self) -> &str {
        match self {
            StreamName::Stdout => "stdout",
            StreamName::Stderr => "stderr",
            StreamName::Other(other) => other,
        }
    }
}

/// 一格输出。
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// 流输出（`output_type: "stream"`）。
    Stream {
        /// 流名字。
        name: StreamName,
        /// 文本内容，可能含 ANSI 转义序列。
        text: String,
    },
    /// 显示数据（`output_type: "display_data"`），例如 `display()` 或富显示结果。
    DisplayData {
        /// 各 MIME 类型的数据。
        data: MimeBundle,
        /// 输出的元数据（如图片宽高）。
        metadata: Json,
    },
    /// 执行结果（`output_type: "execute_result"`）。
    ExecuteResult {
        /// 对应的执行序号。
        execution_count: Option<i64>,
        /// 各 MIME 类型的数据。
        data: MimeBundle,
        /// 输出的元数据。
        metadata: Json,
    },
    /// 错误（`output_type: "error"`）。
    Error {
        /// 异常类名，例如 `ZeroDivisionError`。
        ename: String,
        /// 异常消息。
        evalue: String,
        /// 带回溯和 ANSI 颜色的各行。
        traceback: Vec<String>,
    },
    /// 不认识的输出类型，保留原始 JSON。
    Unknown(Json),
}

/// 一个单元格。
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// 单元格 id（nbformat 4.5 起）；旧文件里没有。
    pub id: Option<String>,
    /// 单元格类型。
    pub kind: CellKind,
    /// 源码，多行时以 `\n` 分隔（文件里的字符串数组已经拼接）。
    pub source: String,
    /// 执行序号；未执行或非代码格为 `None`。
    pub execution_count: Option<i64>,
    /// 输出（通常只有代码格有）。
    pub outputs: Vec<Output>,
    /// 输出是否因为超过 [`crate::Limits::max_outputs`] 被舍弃了后面的部分。
    pub outputs_truncated: bool,
    /// 单元格元数据；缺失时为空对象。
    pub metadata: Json,
    /// Markdown 单元格的附件：文件名 → MIME 包（图片等）。
    pub attachments: BTreeMap<String, MimeBundle>,
    /// 本 crate 不解析的单元格字段（例如 `cell_type` 之外的扩展字段）。
    pub extra: BTreeMap<String, Json>,
}

impl Cell {
    /// 按附件文件名取 MIME 包；没有时返回 `None`。
    pub fn attachment(&self, name: &str) -> Option<&MimeBundle> {
        self.attachments.get(name)
    }

    /// 读取一个布尔元数据，例如 `collapsed`、`jupyter.source_hidden`；缺失或类型不符返回 `None`。
    pub fn metadata_bool(&self, key: &str) -> Option<bool> {
        self.metadata.get(key).and_then(Json::as_bool)
    }

    /// 单元格元数据里是否要求折叠（`collapsed: true`，顶层或 `jupyter` 子对象里）。
    pub fn is_collapsed(&self) -> bool {
        self.metadata_bool("collapsed") == Some(true)
            || self
                .metadata
                .get("jupyter")
                .and_then(|jupyter| jupyter.get("collapsed"))
                .and_then(Json::as_bool)
                == Some(true)
    }
}

/// 一个笔记本。
#[derive(Debug, Clone, PartialEq)]
pub struct Notebook {
    /// nbformat 主版本号，目前只接受 4。
    pub nbformat: u32,
    /// nbformat 次版本号。
    pub nbformat_minor: u32,
    /// 笔记本元数据（`kernelspec`、`language_info` 等）；缺失时为空对象。
    pub metadata: Json,
    /// 单元格，按文件顺序。
    pub cells: Vec<Cell>,
    /// 本 crate 不解析的顶层字段。
    pub extra: BTreeMap<String, Json>,
}

impl Notebook {
    /// 内核语言名：优先 `metadata.kernelspec.language`，其次 `metadata.language_info.name`，
    /// 都没有时返回 `"python"`。
    pub fn language(&self) -> &str {
        self.kernelspec_str("language")
            .or_else(|| self.language_info_str("name"))
            .unwrap_or("python")
    }

    /// 内核名字（`metadata.kernelspec.name`），例如 `python3`。
    pub fn kernel_name(&self) -> Option<&str> {
        self.kernelspec_str("name")
    }

    /// 内核显示名（`metadata.kernelspec.display_name`），例如 `Python 3 (ipykernel)`。
    pub fn kernel_display_name(&self) -> Option<&str> {
        self.kernelspec_str("display_name")
    }

    /// 语言版本（`metadata.language_info.version`），例如 `3.11.9`。
    pub fn language_version(&self) -> Option<&str> {
        self.language_info_str("version")
    }

    /// 代码格默认的语法高亮语言 id：把内核语言名映射到 `winc-syntax` 的语言 id，
    /// 不认识的按小写原名返回。
    pub fn highlight_language(&self) -> &str {
        let language = self.language();
        if language.eq_ignore_ascii_case("python") {
            "python"
        } else if language.eq_ignore_ascii_case("r") {
            "r"
        } else if language.eq_ignore_ascii_case("julia") {
            "julia"
        } else {
            language
        }
    }

    /// 取 `metadata.kernelspec.<key>` 的字符串值。
    fn kernelspec_str(&self, key: &str) -> Option<&str> {
        self.metadata
            .get("kernelspec")
            .and_then(|spec| spec.get(key))
            .and_then(Json::as_str)
    }

    /// 取 `metadata.language_info.<key>` 的字符串值。
    fn language_info_str(&self, key: &str) -> Option<&str> {
        self.metadata
            .get("language_info")
            .and_then(|info| info.get(key))
            .and_then(Json::as_str)
    }
}
