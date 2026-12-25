//! 笔记本预览中的查找与替换：在单元格源码里查找，供查找条（`Ctrl+F`/`Ctrl+H`）使用。
//!
//! 与文本查找共用查找条的查询、替换文字与选项（区分大小写、全字、正则）；命中按单元格
//! 源码里的字节范围记录，上限为 [`winc_editor::MAX_MATCHES`]。关闭查找条时释放匹配列表。

use std::collections::HashSet;
use std::sync::Arc;

use winc_editor::{DocumentId, PreviewKind, TextSearch};
use winc_i18n::t;
use winc_notebook::{CellKind, Notebook, Output};
use winc_preview::markdown::{Block, Inline, SourceMap};

use super::edit::CellEdit;
use crate::app::App;

/// 命中所在的查找部分；按此顺序排列（源码、渲染后的 Markdown、输出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum MatchPart {
    #[default]
    Source,
    RenderedMarkdown,
    Output,
}

/// 笔记本查找条上的部分过滤器：全部或只看某一部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FindPartFilter {
    #[default]
    All,
    Source,
    RenderedMarkdown,
    Output,
}

impl FindPartFilter {
    fn cycle(self) -> Self {
        match self {
            Self::All => Self::Source,
            Self::Source => Self::RenderedMarkdown,
            Self::RenderedMarkdown => Self::Output,
            Self::Output => Self::All,
        }
    }

    pub(crate) fn includes(self, part: MatchPart) -> bool {
        match self {
            Self::All => true,
            Self::Source => part == MatchPart::Source,
            Self::RenderedMarkdown => part == MatchPart::RenderedMarkdown,
            Self::Output => part == MatchPart::Output,
        }
    }

    pub(crate) fn is_all(self) -> bool {
        self == Self::All
    }
}

/// 一处命中：单元格序号、所在部分、输出序号（仅输出部分）以及字节范围（左闭右开）。
///
/// 源码和渲染后的 Markdown 部分的范围都在单元格源码里（渲染文本经来源对照映射回源码）；
/// 输出部分的范围在输出的可见文本里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct NotebookMatch {
    pub(crate) cell: usize,
    pub(crate) part: MatchPart,
    pub(crate) output: Option<usize>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// 一次查找所依据的文档、版本、正在编辑的格与条件；变化时重新扫描。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotebookFindKey {
    pub(crate) doc: DocumentId,
    pub(crate) revision: u64,
    /// 解析好的笔记本 `Arc` 指针地址，区分同一版本的两份结果。
    pub(crate) notebook: usize,
    /// 正在编辑的单元格及其文字修订号（未写回文档的文字也要参与查找）。
    pub(crate) edit: Option<(usize, u64)>,
    pub(crate) query: String,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) regex: bool,
    /// 只看某个部分（全部、源码、渲染后的 Markdown、输出）。
    pub(crate) filter: FindPartFilter,
}

/// 笔记本查找状态：匹配列表、当前命中、已编译的匹配器与错误说明。
#[derive(Debug, Default)]
pub(crate) struct NotebookFind {
    key: Option<NotebookFindKey>,
    matcher: Option<TextSearch>,
    matches: Vec<NotebookMatch>,
    current: Option<usize>,
    error: Option<String>,
    capped: bool,
    filter: FindPartFilter,
}

impl NotebookFind {
    /// 第 `cell` 格里的命中切片（利用 `matches` 按 `cell` 升序排列）。
    pub(crate) fn matches_in_cell(&self, cell: usize) -> &[NotebookMatch] {
        let start = self.matches.partition_point(|m| m.cell < cell);
        let end = self.matches.partition_point(|m| m.cell <= cell);
        &self.matches[start..end]
    }

    /// 当前命中。
    pub(crate) fn current_match(&self) -> Option<NotebookMatch> {
        self.current.and_then(|i| self.matches.get(i).copied())
    }

    /// 当前命中在全部命中中的序号（从 0 起）。
    pub(crate) fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// 命中总数。
    pub(crate) fn total(&self) -> usize {
        self.matches.len()
    }

    /// 查询无法编译时的错误说明。
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 命中数是否已达到上限。
    pub(crate) fn exceeds_limit(&self) -> bool {
        self.capped
    }

    /// 清空结果并释放内存。
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// 按 `key` 扫描笔记本：单元格源码、Markdown 渲染后的文本和输出文本。
    ///
    /// `editing` 为正在编辑的单元格及其当前文字。渲染后的 Markdown 命中会经来源对照映射回
    /// 源码范围，并与源码命中相同范围去重；输出命中记录输出序号和输出文本里的范围。
    pub(crate) fn update(
        &mut self,
        key: NotebookFindKey,
        notebook: &Notebook,
        editing: Option<(usize, &str)>,
    ) {
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let keep = self.current_match();
        self.matches.clear();
        self.current = None;
        self.error = None;
        self.capped = false;
        self.matcher = None;
        self.filter = key.filter;
        if !key.query.is_empty() {
            match TextSearch::new(&key.query, key.case_sensitive, key.whole_word, key.regex) {
                Ok(matcher) => {
                    let mut matches = Vec::new();
                    let mut seen_src = HashSet::new();
                    if key.filter.includes(MatchPart::Source) {
                        'source: for (cell_index, cell) in notebook.cells.iter().enumerate() {
                            let source = match editing {
                                Some((edit_cell, text)) if edit_cell == cell_index => text,
                                _ => cell.source.as_str(),
                            };
                            if source.is_empty() {
                                continue;
                            }
                            for (start, end) in matcher.find_all(source) {
                                if matches.len() >= winc_editor::MAX_MATCHES {
                                    self.capped = true;
                                    break 'source;
                                }
                                matches.push(NotebookMatch {
                                    cell: cell_index,
                                    part: MatchPart::Source,
                                    output: None,
                                    start,
                                    end,
                                });
                                seen_src.insert((start, end));
                            }
                        }
                    }
                    if key.filter.includes(MatchPart::RenderedMarkdown) && !self.capped {
                        'rendered: for (cell_index, cell) in notebook.cells.iter().enumerate() {
                            if !matches!(cell.kind, CellKind::Markdown) {
                                continue;
                            }
                            let source = match editing {
                                Some((edit_cell, text)) if edit_cell == cell_index => text,
                                _ => cell.source.as_str(),
                            };
                            if source.is_empty() {
                                continue;
                            }
                            let parsed = winc_preview::markdown::parse(source);
                            let mut scan = RenderedScan {
                                source,
                                matcher: &matcher,
                                cell: cell_index,
                                skip: &seen_src,
                                seen: HashSet::new(),
                                matches: &mut matches,
                                capped: &mut self.capped,
                            };
                            for (block, range) in parsed.blocks.iter().zip(parsed.ranges.iter()) {
                                if scan.block(block, range.start) {
                                    break 'rendered;
                                }
                            }
                        }
                    }
                    if key.filter.includes(MatchPart::Output) && !self.capped {
                        'outputs: for (cell_index, cell) in notebook.cells.iter().enumerate() {
                            for (output_index, output) in cell.outputs.iter().enumerate() {
                                let text = output_search_text(output);
                                if text.is_empty() {
                                    continue;
                                }
                                for (start, end) in matcher.find_all(&text) {
                                    if matches.len() >= winc_editor::MAX_MATCHES {
                                        self.capped = true;
                                        break 'outputs;
                                    }
                                    matches.push(NotebookMatch {
                                        cell: cell_index,
                                        part: MatchPart::Output,
                                        output: Some(output_index),
                                        start,
                                        end,
                                    });
                                }
                            }
                        }
                    }
                    matches.sort_unstable();
                    self.matches = matches;
                    self.matcher = Some(matcher);
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(keep) = keep
            && let Ok(index) = self.matches.binary_search(&keep)
        {
            self.current = Some(index);
        }
        self.key = Some(key);
    }

    /// 当前部分过滤器。
    pub(crate) fn part_filter(&self) -> FindPartFilter {
        self.filter
    }

    /// 按「全部 → 源码 → 渲染后的 Markdown → 输出」切换部分过滤器。
    pub(crate) fn cycle_part_filter(&mut self) -> FindPartFilter {
        self.filter = self.filter.cycle();
        self.filter
    }

    /// 把当前命中设为 `m`（重新扫描后恢复高亮）。
    pub(crate) fn set_current(&mut self, m: NotebookMatch) {
        if let Ok(index) = self.matches.binary_search(&m) {
            self.current = Some(index);
        }
    }

    /// 展开 `range`（字节范围）处匹配的替换文字。
    fn replacement_text(
        &self,
        source: &str,
        range: (usize, usize),
        replacement: &str,
    ) -> Option<String> {
        self.matcher
            .as_ref()
            .and_then(|matcher| matcher.replace_text(source, range, replacement))
    }

    /// 从 `(cell, part, output, pos)` 起查找下一处命中（`backwards` 时为上一处），到两端后绕回。
    pub(crate) fn next_from(
        &mut self,
        cell: usize,
        part: MatchPart,
        output: Option<usize>,
        pos: usize,
        backwards: bool,
    ) -> Option<(usize, NotebookMatch)> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index = if backwards {
            let before = self.matches.partition_point(|m| {
                (m.cell, m.part, m.output, m.start) < (cell, part, output, pos)
            });
            if before > 0 { before - 1 } else { len - 1 }
        } else {
            let at = self.matches.partition_point(|m| {
                (m.cell, m.part, m.output, m.start) < (cell, part, output, pos)
            });
            if at < len { at } else { 0 }
        };
        self.current = Some(index);
        Some((index, self.matches[index]))
    }
}

/// 输出的可见文本：流输出去 ANSI，富输出按显示优先级取 HTML（转 Markdown）、Markdown、
/// JSON 或纯文本，错误取回溯（没有回溯时取类名与消息），未知输出写成 JSON。
fn output_search_text(output: &Output) -> String {
    match output {
        Output::Stream { text, .. } => winc_notebook::strip_ansi(text),
        Output::DisplayData { data, .. } | Output::ExecuteResult { data, .. } => {
            if let Some(value) = data.get("text/html") {
                return winc_notebook::html_to_markdown(&winc_notebook::text_plain(value));
            }
            for mime in ["text/markdown", "application/json", "text/plain"] {
                if let Some(value) = data.get(mime) {
                    return winc_notebook::text_plain(value);
                }
            }
            String::new()
        }
        Output::Error {
            ename,
            evalue,
            traceback,
        } => {
            if traceback.is_empty() {
                if evalue.is_empty() {
                    ename.clone()
                } else {
                    format!("{ename}: {evalue}")
                }
            } else {
                traceback
                    .iter()
                    .map(|line| winc_notebook::strip_ansi(line))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        Output::Unknown(raw) => raw.write(0),
    }
}

/// 把代码块里命中的文字范围经 `SourceMap` 映射回单元格源码的字节范围。
fn mapped_code_range(
    map: &SourceMap,
    source: &str,
    base: usize,
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let start = base + map.source(start)?;
    let last = base + map.source(end.checked_sub(1)?)?;
    let ch = source.get(last..)?.chars().next()?;
    let end = last + ch.len_utf8();
    (start < end).then_some((start, end))
}

/// 遍历渲染后的 Markdown 块，把行内文字和代码块的命中映射回源码范围并去重。
struct RenderedScan<'a> {
    source: &'a str,
    matcher: &'a TextSearch,
    cell: usize,
    skip: &'a HashSet<(usize, usize)>,
    seen: HashSet<(usize, usize)>,
    matches: &'a mut Vec<NotebookMatch>,
    capped: &'a mut bool,
}

impl RenderedScan<'_> {
    /// 记录一处源码范围；已出现（或与源码命中重复）时跳过。返回是否达到上限。
    fn push_range(&mut self, range: (usize, usize)) -> bool {
        if self.skip.contains(&range) || !self.seen.insert(range) {
            return false;
        }
        if self.matches.len() >= winc_editor::MAX_MATCHES {
            *self.capped = true;
            return true;
        }
        self.matches.push(NotebookMatch {
            cell: self.cell,
            part: MatchPart::RenderedMarkdown,
            output: None,
            start: range.0,
            end: range.1,
        });
        false
    }

    fn inline(&mut self, inline: &Inline, base: usize) -> bool {
        if inline.text.is_empty() || inline.map.is_empty() {
            return false;
        }
        for (start, end) in self.matcher.find_all(&inline.text) {
            let Some(start) = inline.source_of(start) else {
                continue;
            };
            let Some(last) = inline.source_of(end.saturating_sub(1)) else {
                continue;
            };
            let start = base + start;
            let last = base + last;
            let Some(ch) = self.source.get(last..).and_then(|s| s.chars().next()) else {
                continue;
            };
            let end = last + ch.len_utf8();
            if start < end && self.push_range((start, end)) {
                return true;
            }
        }
        false
    }

    fn block(&mut self, block: &Block, base: usize) -> bool {
        match block {
            Block::Paragraph(inline) | Block::Heading(_, inline) => self.inline(inline, base),
            Block::Code { text, map, .. } => {
                if text.is_empty() || map.is_empty() {
                    return false;
                }
                for (start, end) in self.matcher.find_all(text) {
                    if let Some(range) = mapped_code_range(map, self.source, base, start, end)
                        && self.push_range(range)
                    {
                        return true;
                    }
                }
                false
            }
            Block::Quote(_, blocks) | Block::Footnote(_, blocks) => self.blocks(blocks, base),
            Block::List(_, items) => {
                for item in items {
                    if self.blocks(&item.blocks, base) {
                        return true;
                    }
                }
                false
            }
            Block::Table(_, rows, _) => {
                for row in rows {
                    for inline in row {
                        if self.inline(inline, base) {
                            return true;
                        }
                    }
                }
                false
            }
            Block::Details {
                summary, blocks, ..
            } => self.inline(summary, base) || self.blocks(blocks, base),
            Block::Math(..) | Block::Rule(_) => false,
        }
    }

    fn blocks(&mut self, blocks: &[Block], base: usize) -> bool {
        for block in blocks {
            if self.block(block, base) {
                return true;
            }
        }
        false
    }
}

/// 在 `text` 的字节偏移 `at` 处取一个由字母、数字或下划线组成的词。
fn word_at_byte(text: &str, at: usize) -> Option<&str> {
    let at = super::edit::boundary(text, at);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = at;
    for (i, c) in text[..at].char_indices().rev() {
        if is_word(c) {
            start = i;
        } else {
            break;
        }
    }
    let mut end = at;
    for (i, c) in text[at..].char_indices() {
        if is_word(c) {
            end = at + i + c.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then_some(&text[start..end])
}

impl App {
    /// 当前标签是否只显示笔记本预览，且查找应作用于笔记本源码。
    pub(crate) fn notebook_find_subject(&self) -> bool {
        self.editor.active().is_some_and(|doc| {
            doc.preview_kind() == Some(PreviewKind::Notebook)
                && !doc.shows_text()
                && doc
                    .notebook
                    .as_ref()
                    .is_some_and(|v| v.notebook().is_some())
        })
    }

    /// 查找条正开着，并且查找作用于笔记本。
    pub(crate) fn notebook_find_active(&self) -> bool {
        self.bars.find.open && self.notebook_find_subject()
    }

    /// 打开笔记本查找时预填的文字：取当前编辑格的选区或光标下的词。
    pub(crate) fn notebook_search_seed(&self) -> Option<String> {
        let edit = self.preview.notebook.edit.as_ref()?;
        let seed = if edit.has_selection() {
            edit.selected_text()
        } else {
            word_at_byte(&edit.text, edit.caret)?
        };
        (!seed.is_empty() && seed.chars().count() < 200 && !seed.contains(['\n', '\r']))
            .then(|| seed.to_owned())
    }

    /// 按查找条当前条件刷新笔记本查找结果。
    pub(crate) fn notebook_find_update(&mut self) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        let Some(notebook) = doc.notebook.as_ref().and_then(|v| v.notebook()).cloned() else {
            return;
        };
        let editing = self
            .preview
            .notebook
            .edit
            .as_ref()
            .map(|e| (e.cell, e.revision(), e.text.as_str()));
        let key = NotebookFindKey {
            doc: doc.id,
            revision: doc.revision,
            notebook: Arc::as_ptr(&notebook) as usize,
            edit: editing.map(|(cell, revision, _)| (cell, revision)),
            query: self.bars.search.query.clone(),
            case_sensitive: self.bars.search.case_sensitive,
            whole_word: self.bars.search.whole_word,
            regex: self.bars.search.regex,
            filter: self.preview.notebook.find.part_filter(),
        };
        self.preview.notebook.find.update(
            key,
            &notebook,
            editing.map(|(cell, _, text)| (cell, text)),
        );
    }

    /// 笔记本查找条筛选按钮：切换只看源码、渲染后的 Markdown、输出或全部。
    pub(crate) fn notebook_cycle_find_part(&mut self) {
        self.preview.notebook.find.cycle_part_filter();
        self.notebook_find_update();
        if self.preview.notebook.find.current_index().is_none() {
            self.notebook_find_step(false, true);
        }
        self.request_redraw();
    }

    /// 笔记本查找：从当前位置跳到上一处或下一处命中（`inclusive` 为真时包含光标所在处）。
    pub(crate) fn notebook_find_step(&mut self, backwards: bool, inclusive: bool) {
        self.notebook_find_update();
        let edit_pos = self.preview.notebook.edit.as_ref().map(|edit| {
            let sel = edit.selection();
            let pos = if backwards {
                sel.start
            } else if inclusive {
                sel.start
            } else {
                sel.end
            };
            (edit.cell, pos)
        });
        let current = self.preview.notebook.find.current_match();
        let (cell, part, output, pos) = match current {
            // 正在编辑源码且当前命中在源码里时，以编辑器的光标/选区为准。
            Some(m) if edit_pos.is_some() && m.part == MatchPart::Source => {
                let (cell, pos) = edit_pos.unwrap();
                (cell, MatchPart::Source, None, pos)
            }
            Some(m) => {
                let pos = if backwards {
                    m.start
                } else if inclusive {
                    m.start
                } else {
                    m.end
                };
                (m.cell, m.part, m.output, pos)
            }
            None => match edit_pos {
                Some((cell, pos)) => (cell, MatchPart::Source, None, pos),
                // 没有选区和当前命中：反向从头绕回，取最后一处。
                None if backwards => (usize::MAX, MatchPart::Output, Some(usize::MAX), usize::MAX),
                None => (0, MatchPart::Source, None, 0),
            },
        };
        if let Some((_, m)) = self
            .preview
            .notebook
            .find
            .next_from(cell, part, output, pos, backwards)
        {
            self.reveal_notebook_match(m);
        }
        self.request_redraw();
    }

    /// 把命中的单元格滚进可视区；源码和渲染后的 Markdown 命中进入编辑并选中，
    /// 输出命中只选中单元格并滚动到它（输出只读，不进入编辑）。
    fn reveal_notebook_match(&mut self, m: NotebookMatch) {
        if m.part == MatchPart::Output {
            self.notebook_scroll_to_cell(m.cell);
            self.notebook_commit_edit();
            self.notebook_set_focus(Some(m.cell));
            // 切换编辑状态会写回旧格，重新扫描后恢复当前命中。
            self.notebook_find_update();
            self.preview.notebook.find.set_current(m);
            self.reset_blink();
            self.request_redraw();
            return;
        }
        self.notebook_scroll_to_cell(m.cell);
        self.notebook_set_focus(Some(m.cell));
        let already = self
            .preview
            .notebook
            .edit
            .as_ref()
            .is_some_and(|e| e.cell == m.cell);
        if !already {
            self.notebook_commit_edit();
            let Some(notebook) = self.active_notebook() else {
                return;
            };
            let Some(source) = notebook.cells.get(m.cell).map(|c| c.source.clone()) else {
                return;
            };
            self.preview.notebook.edit = Some(CellEdit::new(m.cell, source, m.start));
        }
        if let Some(edit) = self.preview.notebook.edit.as_mut() {
            edit.select_range(m.start, m.end);
        }
        // 切换编辑格会写回旧格，重新扫描后用位置恢复当前命中。
        self.notebook_find_update();
        self.preview.notebook.find.set_current(m);
        self.reset_blink();
        self.request_redraw();
    }

    /// 把第 `cell` 格滚到可见区域内（已可见时不滚动）。
    pub(crate) fn notebook_scroll_to_cell(&mut self, cell: usize) {
        let Some(cache) = self.preview.notebook.cache.as_ref() else {
            return;
        };
        let Some(laid) = cache.cells.get(cell) else {
            return;
        };
        let view_h = if self.preview.notebook.layout.content.h > 0.0 {
            self.preview.notebook.layout.content.h
        } else {
            self.preview.notebook.layout.area.h
        };
        if view_h <= 0.0 {
            return;
        }
        let max_scroll = self.preview.notebook.layout.max_scroll.max(0.0);
        let top = f64::from(laid.top);
        let bottom = f64::from(laid.top + laid.height);
        let scroll = self.preview.notebook.scroll;
        if top < scroll {
            self.preview.notebook.scroll = (top - 12.0).clamp(0.0, max_scroll);
        } else if bottom > scroll + f64::from(view_h) {
            let target = (bottom - f64::from(view_h) + 12.0).min(top);
            self.preview.notebook.scroll = target.clamp(0.0, max_scroll);
        }
    }

    /// 替换当前选中的匹配；若当前选区不是匹配，则只跳到下一处。
    pub(crate) fn notebook_replace_current(&mut self) {
        self.notebook_find_update();
        let Some(m) = self.preview.notebook.find.current_match() else {
            self.notebook_find_step(false, true);
            return;
        };
        // 只有源码命中可以替换；渲染后的 Markdown 和输出命中只跳到下一处。
        if m.part != MatchPart::Source {
            self.notebook_find_step(false, false);
            return;
        }
        let matches_sel = self.preview.notebook.edit.as_ref().is_some_and(|e| {
            e.cell == m.cell
                && !e.has_multi()
                && e.selection().start == m.start
                && e.selection().end == m.end
        });
        if !matches_sel {
            self.notebook_find_step(false, false);
            return;
        }
        let replacement = self.bars.search.replacement.clone();
        let inserted = {
            let Some(edit) = self.preview.notebook.edit.as_ref() else {
                return;
            };
            let Some(text) = self.preview.notebook.find.replacement_text(
                &edit.text,
                (m.start, m.end),
                &replacement,
            ) else {
                return;
            };
            text
        };
        if let Some(edit) = self.preview.notebook.edit.as_mut() {
            edit.replace(&inserted);
        }
        self.notebook_after_edit(true);
        self.notebook_find_update();
        let pos = m.start + inserted.len();
        if let Some((_, next)) =
            self.preview
                .notebook
                .find
                .next_from(m.cell, MatchPart::Source, None, pos, false)
        {
            self.reveal_notebook_match(next);
        }
        self.request_redraw();
    }

    /// 替换所有单元格里的全部匹配：克隆笔记本并只调用一次 `rewrite_notebook`，记作一步撤销。
    ///
    /// 只替换源码匹配：部分过滤器为渲染后的 Markdown 或输出时源码匹配不在结果里，
    /// 与“替换当前”一致，不去改源码。
    pub(crate) fn notebook_replace_all(&mut self) {
        let query = self.bars.search.query.clone();
        if query.is_empty() {
            return;
        }
        if !self
            .preview
            .notebook
            .find
            .part_filter()
            .includes(MatchPart::Source)
        {
            self.flash(t!("editor-replace-none"));
            self.request_redraw();
            return;
        }
        let matcher = match TextSearch::new(
            &query,
            self.bars.search.case_sensitive,
            self.bars.search.whole_word,
            self.bars.search.regex,
        ) {
            Ok(matcher) => matcher,
            Err(reason) => {
                self.flash(reason);
                return;
            }
        };
        let replacement = self.bars.search.replacement.clone();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let mut next = (*notebook).clone();
        if let Some(edit) = self.preview.notebook.edit.as_ref() {
            next.set_source(edit.cell, edit.text.clone());
        }
        let mut total = 0usize;
        for cell in &mut next.cells {
            if cell.source.is_empty() {
                continue;
            }
            let source = cell.source.clone();
            let ranges = matcher.find_all(&source);
            if ranges.is_empty() {
                continue;
            }
            let mut text = source.clone();
            for (start, end) in ranges.into_iter().rev() {
                let Some(inserted) = matcher.replace_text(&source, (start, end), &replacement)
                else {
                    continue;
                };
                text.replace_range(start..end, &inserted);
                total += 1;
            }
            if text != cell.source {
                cell.source = text;
            }
        }
        if total == 0 {
            self.flash(t!("editor-replace-none"));
            self.request_redraw();
            return;
        }
        if self.rewrite_notebook(next) {
            // 正在编辑的格子的文字已并入替换结果，丢掉编辑器避免之后写回旧文字。
            self.preview.notebook.edit = None;
            self.flash(t!("editor-replaced", count = total));
            self.preview.notebook.find.clear();
            self.notebook_find_update();
        }
        self.request_redraw();
    }
}
