//! 笔记本预览中的查找与替换：在单元格源码里查找，供查找条（`Ctrl+F`/`Ctrl+H`）使用。
//!
//! 与文本查找共用查找条的查询、替换文字与选项（区分大小写、全字、正则）；命中按单元格
//! 源码里的字节范围记录，上限为 [`winc_editor::MAX_MATCHES`]。关闭查找条时释放匹配列表。

use std::sync::Arc;

use winc_editor::{DocumentId, PreviewKind, TextSearch};
use winc_i18n::t;
use winc_notebook::Notebook;

use super::edit::CellEdit;
use crate::app::App;

/// 一处命中：单元格序号以及源码里的字节范围（左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct NotebookMatch {
    pub(crate) cell: usize,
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

    /// 按 `key` 扫描笔记本所有单元格的源码；`editing` 为正在编辑的单元格及其当前文字。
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
        if !key.query.is_empty() {
            match TextSearch::new(&key.query, key.case_sensitive, key.whole_word, key.regex) {
                Ok(matcher) => {
                    let mut matches = Vec::new();
                    'cells: for (cell_index, cell) in notebook.cells.iter().enumerate() {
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
                                break 'cells;
                            }
                            matches.push(NotebookMatch {
                                cell: cell_index,
                                start,
                                end,
                            });
                        }
                    }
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

    /// 从 `(cell, pos)` 起查找下一处命中（`backwards` 时为上一处），到两端后绕回。
    pub(crate) fn next_from(
        &mut self,
        cell: usize,
        pos: usize,
        backwards: bool,
    ) -> Option<(usize, NotebookMatch)> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index = if backwards {
            let before = self
                .matches
                .partition_point(|m| (m.cell, m.start) < (cell, pos));
            if before > 0 { before - 1 } else { len - 1 }
        } else {
            let at = self
                .matches
                .partition_point(|m| (m.cell, m.start) < (cell, pos));
            if at < len { at } else { 0 }
        };
        self.current = Some(index);
        Some((index, self.matches[index]))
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
        };
        self.preview.notebook.find.update(
            key,
            &notebook,
            editing.map(|(cell, _, text)| (cell, text)),
        );
    }

    /// 笔记本查找：从当前位置跳到上一处或下一处命中（`inclusive` 为真时包含光标所在处）。
    pub(crate) fn notebook_find_step(&mut self, backwards: bool, inclusive: bool) {
        self.notebook_find_update();
        let (cell, pos) = if let Some(edit) = self.preview.notebook.edit.as_ref() {
            let sel = edit.selection();
            let pos = if backwards {
                sel.start
            } else if inclusive {
                sel.start
            } else {
                sel.end
            };
            (edit.cell, pos)
        } else if let Some(m) = self.preview.notebook.find.current_match() {
            let pos = if backwards {
                m.start
            } else if inclusive {
                m.start
            } else {
                m.end
            };
            (m.cell, pos)
        } else if backwards {
            // 没有选区和当前命中：反向从头绕回，取最后一处。
            (usize::MAX, usize::MAX)
        } else {
            (0, 0)
        };
        if let Some((_, m)) = self.preview.notebook.find.next_from(cell, pos, backwards) {
            self.reveal_notebook_match(m);
        }
        self.request_redraw();
    }

    /// 把命中的单元格滚进可视区，进入编辑并选中 `m` 对应的字节范围。
    fn reveal_notebook_match(&mut self, m: NotebookMatch) {
        self.notebook_scroll_to_cell(m.cell);
        self.preview.notebook.focus = Some(m.cell);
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
    fn notebook_scroll_to_cell(&mut self, cell: usize) {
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
        if let Some((_, next)) = self.preview.notebook.find.next_from(m.cell, pos, false) {
            self.reveal_notebook_match(next);
        }
        self.request_redraw();
    }

    /// 替换所有单元格里的全部匹配：克隆笔记本并只调用一次 `rewrite_notebook`，记作一步撤销。
    pub(crate) fn notebook_replace_all(&mut self) {
        let query = self.bars.search.query.clone();
        if query.is_empty() {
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
