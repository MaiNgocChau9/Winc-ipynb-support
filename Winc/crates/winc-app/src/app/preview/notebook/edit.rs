//! 在笔记本视图里就地编辑一个单元格的源码：光标、选区、插入、删除、按行列移动。
//!
//! 这里只处理纯文本，不涉及绘制和文档；逐次编辑后由调用方写回笔记本
//! （[`crate::app::preview::notebook::NotebookPreview`] 的 `edit` 字段）。
//!
//! 光标（`caret`）和选区锚点（`anchor`）都是单元格源码中的字节偏移，总是停在字符边界上。
//! 列按字符计，与等宽字体的绘制一致。

use std::ops::Range;

use winc_config::{AutoPair, AutoPairs};
use winc_core::transform::{self, Case};

/// 一个选择区：锚点与光标（字节偏移）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) anchor: usize,
    pub(crate) caret: usize,
}

impl Selection {
    pub(crate) fn caret(caret: usize) -> Self {
        Self {
            anchor: caret,
            caret,
        }
    }

    pub(crate) fn new(anchor: usize, caret: usize) -> Self {
        Self { anchor, caret }
    }

    pub(crate) fn start(&self) -> usize {
        self.caret.min(self.anchor)
    }

    pub(crate) fn end(&self) -> usize {
        self.caret.max(self.anchor)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.caret == self.anchor
    }
}

/// 一次编辑在源码中的一段改动。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Delta {
    /// 改动在源码中的起始字节偏移（多光标时按升序排列、互不重叠，均为改动前的偏移）。
    from: usize,
    /// 被删除的文字。
    removed: String,
    /// 插入的文字。
    inserted: String,
}

/// 撤销记录：一次编辑前后的选区状态和改动范围，可供单元格内的撤销与重做使用。
///
/// 只保存被删掉的文字和插入的文字，不复制整段源码，因此长单元格反复编辑时占用很小。
#[derive(Debug, Clone, PartialEq, Eq)]
struct EditOp {
    /// 这次编辑的所有改动（单光标时只有一个）。
    deltas: Vec<Delta>,
    /// 改动前的选区，主选区在第一个。
    before: Vec<Selection>,
    /// 改动后的选区，主选区在第一个。
    after: Vec<Selection>,
    /// 改动类型，用于合并连续输入（见 [`OP_INSERT`] 等）。
    kind: u8,
}

/// 一次多光标编辑里的一个位置（偏移都是改动前的）。
struct SiteEdit {
    from: usize,
    to: usize,
    insert: String,
    /// 新锚点/新光标相对 `from`（插入文字之后）的偏移。
    anchor: usize,
    caret: usize,
    primary: bool,
}

const OP_INSERT: u8 = 0;
const OP_BACKSPACE: u8 = 1;
const OP_DELETE: u8 = 2;
const OP_OTHER: u8 = 3;

/// 单元格内保存的撤销状态数量上限，避免长文本反复编辑时占用过多内存。
const MAX_UNDO: usize = 128;

/// 单个单元格撤销栈保存的字节上限。
const MAX_UNDO_BYTES: usize = 1 << 20;

/// 同时存在的选区（光标）数量上限。
const MAX_CURSORS: usize = 256;

/// 键盘列选择（`ColumnSelect*`）当前拖出的矩形：锚点行列、光标端行列和上次选区。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ColumnBox {
    anchor: (usize, usize),
    head: (usize, usize),
    selections: Vec<Selection>,
    revision: u64,
}

/// 列选择扩展方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnStep {
    Up,
    Down,
    Left,
    Right,
}

/// 光标撤销历史保存的状态数量上限。
const MAX_CURSOR_HISTORY: usize = 128;

/// 一个正在编辑的单元格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CellEdit {
    /// 单元格序号。
    pub(crate) cell: usize,
    /// 单元格源码。
    pub(crate) text: String,
    /// 主光标位置（字节偏移）。
    pub(crate) caret: usize,
    /// 主选区锚点（字节偏移）；与 `caret` 相同表示没有选区。
    pub(crate) anchor: usize,
    /// 主光标以外的选区（多光标），始终按起点排序、互不重叠。
    extra: Vec<Selection>,
    /// 多光标操作之前的选区历史，供“撤销光标”使用。
    cursor_history: Vec<Vec<Selection>>,
    /// 扩大选区前的状态栈，供“缩小选区”逐级退回。
    expand_stack: Vec<Vec<Selection>>,
    /// 最近一次键盘列选择的状态；选区或文字变化后自动失效。
    column_box: Option<ColumnBox>,
    /// 上下移动时想要的列（字符数）；左右移动和编辑后清空。
    pub(crate) goal: Option<usize>,
    /// 单元格内的撤销栈。
    undo: Vec<EditOp>,
    /// 单元格内的重做栈。
    redo: Vec<EditOp>,
    /// 文字每改动一次就加一，供调用方判断是否需要刷新缓存，不必比较整段源码。
    revision: u64,
}

/// 两个选区是否冲突：相交、同为空光标落在同一点，或空光标落在另一个选区的起点上。
fn selections_conflict(a: Selection, b: Selection) -> bool {
    if a.is_empty() && b.is_empty() {
        return a.caret == b.caret;
    }
    if a.is_empty() {
        return b.start() <= a.caret && a.caret < b.end();
    }
    if b.is_empty() {
        return a.start() <= b.caret && b.caret < a.end();
    }
    a.start() < b.end() && b.start() < a.end()
}

/// 限制撤销栈的长度和字节数，从最旧的记录开始丢弃。
fn trim_stack(stack: &mut Vec<EditOp>) {
    while stack.len() > MAX_UNDO {
        stack.remove(0);
    }
    let mut bytes: usize = stack
        .iter()
        .map(|op| {
            op.deltas
                .iter()
                .map(|d| d.removed.len() + d.inserted.len())
                .sum::<usize>()
        })
        .sum();
    while bytes > MAX_UNDO_BYTES && stack.len() > 1 {
        if let Some(op) = stack.first() {
            bytes -= op
                .deltas
                .iter()
                .map(|d| d.removed.len() + d.inserted.len())
                .sum::<usize>();
        }
        stack.remove(0);
    }
}

impl CellEdit {
    /// 开始编辑 `cell` 的源码 `text`，光标停在 `caret`（会夹到字符边界上）。
    pub(crate) fn new(cell: usize, text: String, caret: usize) -> Self {
        let caret = boundary(&text, caret);
        Self {
            cell,
            text,
            caret,
            anchor: caret,
            extra: Vec::new(),
            cursor_history: Vec::new(),
            expand_stack: Vec::new(),
            column_box: None,
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
        }
    }

    /// 文字改动计数，每次修改、撤销或重做都会改变。
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// 是否有选区（只看主选区）。
    pub(crate) fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    /// 主选区范围（按字节，已排序）。
    pub(crate) fn selection(&self) -> Range<usize> {
        let (a, b) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        a..b
    }

    /// 主选区。
    fn primary(&self) -> Selection {
        Selection::new(self.anchor, self.caret)
    }

    /// 是否有主光标以外的选区。
    pub(crate) fn has_multi(&self) -> bool {
        !self.extra.is_empty()
    }

    /// 主光标以外的选区（按起点排序）。
    pub(crate) fn extra_selections(&self) -> &[Selection] {
        &self.extra
    }

    /// 全部选区，主选区在最前。
    pub(crate) fn selections(&self) -> Vec<Selection> {
        let mut all = Vec::with_capacity(1 + self.extra.len());
        all.push(self.primary());
        all.extend_from_slice(&self.extra);
        all
    }

    fn clamp_selection(&self, sel: Selection) -> Selection {
        Selection::new(
            boundary(&self.text, sel.anchor),
            boundary(&self.text, sel.caret),
        )
    }

    /// 去掉与主选区或彼此冲突的附加选区，排序并限制数量。
    fn clean_extra(&self, primary: Selection, extra: Vec<Selection>) -> Vec<Selection> {
        let mut kept: Vec<Selection> = Vec::with_capacity(extra.len());
        for sel in extra {
            let sel = self.clamp_selection(sel);
            if selections_conflict(primary, sel)
                || kept.iter().any(|k| selections_conflict(*k, sel))
            {
                continue;
            }
            kept.push(sel);
            if kept.len() + 1 >= MAX_CURSORS {
                break;
            }
        }
        kept.sort_by_key(|s| (s.start(), s.end()));
        kept
    }

    /// 设置主选区与附加选区（会规范化附加选区）。
    fn install_selections(&mut self, primary: Selection, extra: Vec<Selection>) {
        let primary = self.clamp_selection(primary);
        self.anchor = primary.anchor;
        self.caret = primary.caret;
        self.extra = self.clean_extra(primary, extra);
        self.goal = None;
    }

    /// 只保留主选区，丢弃附加光标。
    fn ensure_single(&mut self) {
        self.extra.clear();
    }

    fn record_cursor_history(&mut self, state: Vec<Selection>) {
        if self.cursor_history.last() == Some(&state) {
            return;
        }
        self.cursor_history.push(state);
        if self.cursor_history.len() > MAX_CURSOR_HISTORY {
            self.cursor_history.remove(0);
        }
    }

    fn try_add_selection(&mut self, sel: Selection) -> bool {
        let sel = self.clamp_selection(sel);
        let all = self.selections();
        if all.len() >= MAX_CURSORS || all.iter().any(|s| selections_conflict(*s, sel)) {
            return false;
        }
        self.extra.push(sel);
        let primary = self.primary();
        let extra = std::mem::take(&mut self.extra);
        self.extra = self.clean_extra(primary, extra);
        self.goal = None;
        true
    }

    /// 添加一个选区（例如 Alt+点击）；与已有选区冲突或达到上限时返回 `false`。
    pub(crate) fn add_cursor(&mut self, anchor: usize, caret: usize) -> bool {
        let before = self.selections();
        if !self.try_add_selection(Selection::new(anchor, caret)) {
            return false;
        }
        self.record_cursor_history(before);
        self.stop_merge();
        true
    }

    /// Alt+点击：已有的附加光标就移除，否则添加一个光标。
    pub(crate) fn toggle_cursor_at(&mut self, at: usize) -> bool {
        let at = boundary(&self.text, at);
        if let Some(pos) = self
            .extra
            .iter()
            .position(|s| s.is_empty() && s.caret == at)
        {
            let before = self.selections();
            self.extra.remove(pos);
            self.record_cursor_history(before);
            self.goal = None;
            return true;
        }
        if self.extra.is_empty() && self.primary().is_empty() && self.caret == at {
            return false;
        }
        self.add_cursor(at, at)
    }

    /// 移除所有附加光标，只保留主光标；有附加光标时返回 `true`。
    pub(crate) fn clear_extra_cursors(&mut self) -> bool {
        if self.extra.is_empty() {
            return false;
        }
        let before = self.selections();
        self.record_cursor_history(before);
        self.extra.clear();
        self.goal = None;
        self.stop_merge();
        true
    }

    /// 撤销上一次多光标操作，恢复之前的选区。
    pub(crate) fn cursor_undo(&mut self) -> bool {
        let Some(prev) = self.cursor_history.pop() else {
            return false;
        };
        let Some(&primary) = prev.first() else {
            return false;
        };
        self.install_selections(primary, prev[1..].to_vec());
        self.stop_merge();
        true
    }

    /// 在上一行或下一行的同列处添加光标（从最上/最下的光标继续向外扩展）。
    pub(crate) fn add_cursor_vertical(&mut self, up: bool) -> bool {
        let before = self.selections();
        let (_, col) = self.line_col(self.caret);
        let lines: Vec<usize> = before.iter().map(|s| self.line_col(s.caret).0).collect();
        let last = self.line_col(self.text.len()).0;
        let targets: Vec<usize> = if up {
            let top = lines.iter().copied().min().unwrap_or(0);
            (0..top).rev().collect()
        } else {
            let bottom = lines.iter().copied().max().unwrap_or(0);
            ((bottom + 1)..=last).collect()
        };
        for line in targets {
            let at = self.offset(line, col);
            if self.try_add_selection(Selection::caret(at)) {
                self.record_cursor_history(before);
                self.stop_merge();
                return true;
            }
        }
        false
    }

    /// `Shift+Alt+I`：在每个选中行的行尾放置光标。
    pub(crate) fn add_cursors_to_line_ends(&mut self) {
        let before = self.selections();
        let mut lines: Vec<usize> = Vec::new();
        for sel in &before {
            let (first, last) = self.selected_lines_of(*sel);
            for line in first..=last {
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
        lines.sort_unstable();
        let carets: Vec<usize> = lines
            .into_iter()
            .map(|line| self.line_end(line))
            .take(MAX_CURSORS)
            .collect();
        let Some(&first) = carets.first() else {
            return;
        };
        self.record_cursor_history(before);
        let extra: Vec<Selection> = carets[1..].iter().copied().map(Selection::caret).collect();
        self.install_selections(Selection::caret(first), extra);
        self.stop_merge();
    }

    /// 文本 `needle` 的所有出现位置的起始偏移。
    fn occurrence_starts(&self, needle: &str) -> Vec<usize> {
        self.text.match_indices(needle).map(|(i, _)| i).collect()
    }

    /// `Ctrl+D` / `Ctrl+K Ctrl+D`：把光标处的词或下一个相同的出现加入选区。
    ///
    /// `skip` 为真时跳过下一个出现，选再下一个。
    pub(crate) fn add_next_occurrence(&mut self, skip: bool) -> bool {
        let before = self.selections();
        if !self.has_selection() {
            self.select_word_at(self.caret);
            if !self.has_selection() {
                return false;
            }
            self.record_cursor_history(before);
            return true;
        }
        let working = self.selections();
        let range = self.selection();
        let needle = self.text[range].to_owned();
        let len = needle.len();
        if len == 0 || working.len() >= MAX_CURSORS {
            return false;
        }
        let starts = self.occurrence_starts(&needle);
        let from = working.iter().map(|s| s.end()).max().unwrap_or(0);
        let free = |pos: usize| {
            working
                .iter()
                .all(|s| s.is_empty() || pos >= s.end() || pos + len <= s.start())
        };
        let mut order: Vec<usize> = starts
            .iter()
            .copied()
            .filter(|&p| p >= from && free(p))
            .chain(starts.iter().copied().filter(|&p| p < from && free(p)))
            .collect();
        if skip {
            order = order.into_iter().skip(1).collect();
        }
        let Some(&pos) = order.first() else {
            return false;
        };
        self.record_cursor_history(working);
        self.extra.push(Selection::new(pos, pos + len));
        let primary = self.primary();
        let extra = std::mem::take(&mut self.extra);
        self.extra = self.clean_extra(primary, extra);
        self.goal = None;
        self.stop_merge();
        true
    }

    /// `Ctrl+Shift+L` / `Ctrl+F2`：选中当前选区的词的全部出现。
    pub(crate) fn select_all_occurrences(&mut self) -> bool {
        let before = self.selections();
        if !self.has_selection() {
            self.select_word_at(self.caret);
        }
        if !self.has_selection() {
            return false;
        }
        let range = self.selection();
        let needle = self.text[range.clone()].to_owned();
        let len = needle.len();
        if len == 0 {
            return false;
        }
        let working = self.selections();
        let mut found: Vec<Selection> = working.clone();
        for pos in self.occurrence_starts(&needle) {
            if found.len() >= MAX_CURSORS {
                break;
            }
            let free = found
                .iter()
                .all(|s| s.is_empty() || pos >= s.end() || pos + len <= s.start());
            if free {
                found.push(Selection::new(pos, pos + len));
            }
        }
        if found.len() == working.len() {
            return false;
        }
        self.record_cursor_history(before);
        let primary = found[0];
        self.install_selections(primary, found[1..].to_vec());
        self.stop_merge();
        true
    }

    /// 选中的文字。
    pub(crate) fn selected_text(&self) -> &str {
        let range = self.selection();
        self.text.get(range).unwrap_or("")
    }

    /// 选中 `start..end`（字节偏移）并收起多余光标，用于查找跳转到命中处。
    pub(crate) fn select_range(&mut self, start: usize, end: usize) {
        self.ensure_single();
        self.stop_merge();
        let (start, end) = (boundary(&self.text, start), boundary(&self.text, end));
        self.anchor = start;
        self.caret = end.max(start);
        self.goal = None;
    }

    /// `at` 处的词范围（字母、数字和下划线）；不在词内时为空范围。
    fn word_span(&self, at: usize) -> (usize, usize) {
        let at = boundary(&self.text, at);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut start = at;
        for (i, c) in self.text[..at].char_indices().rev() {
            if is_word(c) {
                start = i;
            } else {
                break;
            }
        }
        let mut end = at;
        for (i, c) in self.text[at..].char_indices() {
            if is_word(c) {
                end = at + i + c.len_utf8();
            } else {
                break;
            }
        }
        (start, end)
    }

    /// 转换选区（无选区时为光标处的词）的大小写；多光标逐个处理，可撤销。
    pub(crate) fn change_case(&mut self, case: Case) {
        let selections = self.selections();
        let mut edits: Vec<SiteEdit> = Vec::with_capacity(selections.len());
        let mut changed = false;
        for (i, sel) in selections.iter().enumerate() {
            let (from, to, empty) = if sel.is_empty() {
                let (a, b) = self.word_span(sel.caret);
                (a, b, true)
            } else {
                (sel.start(), sel.end(), false)
            };
            let old = &self.text[from..to];
            let new = case.apply(old);
            if new != old {
                changed = true;
            }
            let (anchor, caret) = if empty {
                // Chuyển prefix thay vì đếm ký tự: `İ` có thể thành `i` + combining
                // dot, còn `ß` thành `SS`. Caret phải nằm sau toàn bộ grapheme đã đổi.
                let rel = boundary(old, sel.caret.saturating_sub(from).min(old.len()));
                let mapped = case.apply(&old[..rel]);
                let rel = boundary(&new, mapped.len().min(new.len()));
                (rel, rel)
            } else if sel.anchor <= sel.caret {
                (0, new.len())
            } else {
                (new.len(), 0)
            };
            edits.push(SiteEdit {
                from,
                to,
                insert: new,
                anchor,
                caret,
                primary: i == 0,
            });
        }
        if changed {
            self.apply_sites(OP_OTHER, edits);
        }
    }

    /// 当前选区向外扩大一级：词 → 字符串 → 括号内/括号外 → 行 → 整格。
    fn expand_one(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let len = self.text.len();
        let (from, to) = (boundary(&self.text, from), boundary(&self.text, to));
        let mut best: Option<(usize, usize)> = None;
        let mut consider = |a: usize, b: usize| {
            if a <= from && to <= b && (a, b) != (from, to) {
                if best.is_none_or(|(x, y)| (b - a) < (y - x)) {
                    best = Some((a, b));
                }
            }
        };
        if from == to {
            let (ws, we) = self.word_span(from);
            if ws < we {
                consider(ws, we);
            }
        }
        // 同一行内包住选区的引号字符串（不含引号、含引号两级）。
        let first_line = self.line_col(from).0;
        let last_line = self.line_col(to).0;
        if first_line == last_line {
            let line_start = self.offset(first_line, 0);
            let line_end = self.line_end(first_line);
            let line = &self.text[line_start..line_end];
            let mut open: Option<(usize, char)> = None;
            let mut escaped = false;
            for (i, c) in line.char_indices() {
                let pos = line_start + i;
                match open {
                    Some(_) if escaped => escaped = false,
                    Some(_) if c == '\\' => escaped = true,
                    Some((start, q)) if c == q => {
                        let (a, b) = (line_start + start, pos + 1);
                        if a <= from && to <= b {
                            consider(a + 1, b - 1);
                            consider(a, b);
                        }
                        open = None;
                    }
                    Some(_) => {}
                    None if c == '\''
                        && i > 0
                        && line[..i]
                            .chars()
                            .next_back()
                            .is_some_and(char::is_alphanumeric) => {}
                    None if matches!(c, '"' | '\'' | '`') => open = Some((i, c)),
                    None => {}
                }
            }
        }
        // 包住选区的括号对。
        let mut stack: Vec<(usize, char)> = Vec::new();
        for (i, c) in self.text.char_indices() {
            match c {
                '(' | '[' | '{' => stack.push((i, c)),
                ')' | ']' | '}' => {
                    let want = match c {
                        ')' => '(',
                        ']' => '[',
                        _ => '{',
                    };
                    if let Some(&(open, mark)) = stack.last()
                        && mark == want
                    {
                        stack.pop();
                        if open <= from && to <= i {
                            consider(open + 1, i);
                            consider(open, i + 1);
                        }
                    }
                }
                _ => {}
            }
        }
        // 所在行：去缩进、整行、含换行符；最后是整个单元格。
        let line_start = self.offset(first_line, 0);
        let line_end = self.line_end(last_line);
        let indent = self.text[line_start..line_end]
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map_or(line_end, |(i, _)| line_start + i);
        consider(indent, line_end);
        consider(line_start, line_end);
        consider(
            line_start,
            if line_end < len {
                line_end + 1
            } else {
                line_end
            },
        );
        consider(0, len);
        best
    }

    /// 扩大选区（`Shift+Alt+→` / `Ctrl+W`）；多光标逐个扩大。
    pub(crate) fn expand_selection(&mut self) -> bool {
        let before = self.selections();
        let mut changed = false;
        let mut expanded: Vec<Selection> = Vec::with_capacity(before.len());
        for sel in &before {
            match self.expand_one(sel.start(), sel.end()) {
                Some((a, b)) => {
                    changed = true;
                    expanded.push(Selection::new(a, b));
                }
                None => expanded.push(*sel),
            }
        }
        if !changed {
            return false;
        }
        if self.expand_stack.len() >= MAX_UNDO {
            self.expand_stack.remove(0);
        }
        self.expand_stack.push(before);
        let primary = expanded[0];
        self.install_selections(primary, expanded[1..].to_vec());
        self.stop_merge();
        true
    }

    /// 缩小选区（`Shift+Alt+←` / `Ctrl+Shift+W`）：退回上一次扩大的范围；没有记录时收起选区。
    pub(crate) fn shrink_selection(&mut self) -> bool {
        if let Some(prev) = self.expand_stack.pop() {
            let Some(&primary) = prev.first() else {
                return false;
            };
            self.install_selections(primary, prev[1..].to_vec());
            self.stop_merge();
            return true;
        }
        if !self.selections().iter().any(|s| !s.is_empty()) {
            return false;
        }
        let caret = self.selection().start;
        self.ensure_single();
        self.anchor = caret;
        self.caret = caret;
        self.goal = None;
        self.stop_merge();
        true
    }

    /// 交换光标两侧的两个字符（`TransposeLetters`）；光标在行尾时交换它前面的两个字符。
    pub(crate) fn transpose_chars(&mut self) -> bool {
        if self.has_selection() || self.has_multi() {
            return false;
        }
        let pos = boundary(&self.text, self.caret);
        let (line, _) = self.line_col(pos);
        let end = if pos == self.line_end(line) {
            pos
        } else {
            self.step_right(pos)
        };
        if end == 0 {
            return false;
        }
        let middle = self.step_left(end);
        let start = self.step_left(middle);
        if start == middle {
            return false;
        }
        let head = self.text[start..middle].to_owned();
        let tail = self.text[middle..end].to_owned();
        if head == tail {
            self.move_to(end, false);
            return false;
        }
        let inserted = format!("{tail}{head}");
        self.edit_range(start, end, &inserted, OP_OTHER, Some((end, end)));
        true
    }

    /// 按 `descending` 排序选区覆盖的行；选区在一行之内（或没有选区）时排整个单元格。
    /// 忽略大小写比较，相同的小写在前；倒序时整体反转。使用 `winc_core::transform` 的规则。
    pub(crate) fn sort_lines(&mut self, descending: bool) -> bool {
        let rope = ropey::Rope::from_str(&self.text);
        let sel = self.core_selection(self.primary());
        let tx = transform::sort_lines(&rope, sel, descending);
        self.apply_core_transaction(tx)
    }

    /// 删除选区覆盖行（或整个单元格）里重复的行，保留第一次出现的行；行尾换行保持原位。
    pub(crate) fn remove_duplicate_lines(&mut self) -> bool {
        let rope = ropey::Rope::from_str(&self.text);
        let sel = self.core_selection(self.primary());
        let tx = transform::remove_duplicate_lines(&rope, sel);
        self.apply_core_transaction(tx)
    }

    /// 删除选区覆盖行（或整个单元格）里的空行（只含空白也算空行）。
    pub(crate) fn remove_blank_lines(&mut self) -> bool {
        let rope = ropey::Rope::from_str(&self.text);
        let sel = self.core_selection(self.primary());
        let tx = transform::remove_blank_lines(&rope, sel);
        self.apply_core_transaction(tx)
    }

    /// 删除每一行末尾的空格和制表符（全角空格视为内容）。
    pub(crate) fn trim_trailing_whitespace(&mut self) -> bool {
        let rope = ropey::Rope::from_str(&self.text);
        let sel = self.core_selection(self.primary());
        let tx = transform::trim_trailing_whitespace(&rope, sel);
        self.apply_core_transaction(tx)
    }

    /// 跳到配对括号（`JumpToBracket`）：紧邻括号时跳到配对括号，否则跳到包住光标的左括号，
    /// 外面没有时跳到之后第一个括号。返回是否移动了光标。
    pub(crate) fn jump_to_bracket(&mut self) -> bool {
        let rope = ropey::Rope::from_str(&self.text);
        let pos = self.text[..boundary(&self.text, self.caret)]
            .chars()
            .count();
        let Some(target) = transform::jump_to_bracket(&rope, pos) else {
            return false;
        };
        let at = char_to_byte(&self.text, target);
        if at == self.caret && !self.has_selection() {
            return false;
        }
        self.move_to(at, false);
        true
    }

    /// 键盘列选择：从锚点行列向 `step` 扩展矩形选区，每行各有一个选区，光标端所在行为主选区。
    pub(crate) fn column_select(&mut self, step: ColumnStep) -> bool {
        let (anchor, mut head) = match &self.column_box {
            Some(boxed)
                if boxed.revision == self.revision && boxed.selections == self.selections() =>
            {
                (boxed.anchor, boxed.head)
            }
            _ => {
                let at = self.line_col(self.caret);
                (at, at)
            }
        };
        let last_line = self.line_col(self.text.len()).0;
        match step {
            ColumnStep::Up => head.0 = head.0.saturating_sub(1),
            ColumnStep::Down => head.0 = (head.0 + 1).min(last_line),
            ColumnStep::Left => head.1 = head.1.saturating_sub(1),
            ColumnStep::Right => head.1 = head.1.saturating_add(1),
        }
        let first = anchor.0.min(head.0);
        let last = anchor.0.max(head.0);
        let left = anchor.1.min(head.1);
        let right = anchor.1.max(head.1);
        let line_len = |line: usize| {
            let start = self.offset(line, 0);
            let end = self.line_end(line);
            self.text[start..end].chars().count()
        };
        // 框内所有行都比左边短时（包括零宽列），每行在行尾各放一个光标；否则短行跳过。
        let all_short = (first..=last).all(|line| line_len(line) < left);
        let narrow = left == right;
        let mut selections: Vec<Selection> = Vec::new();
        let mut primary = 0;
        for line in first..=last {
            let len = line_len(line);
            let is_head = line == head.0;
            if !is_head && !all_short && (narrow && len < left || !narrow && len <= left) {
                continue;
            }
            if narrow && !all_short && len < left {
                continue;
            }
            let start_col = left.min(len);
            let end_col = right.min(len);
            let sel = Selection::new(
                self.offset(line, start_col),
                self.offset(line, end_col.max(start_col)),
            );
            if is_head {
                primary = selections.len();
            }
            selections.push(sel);
        }
        if selections.is_empty() {
            return false;
        }
        let primary_sel = selections[primary];
        let extra: Vec<Selection> = selections
            .iter()
            .enumerate()
            .filter_map(|(i, &sel)| (i != primary).then_some(sel))
            .collect();
        self.install_selections(primary_sel, extra);
        self.stop_merge();
        self.column_box = Some(ColumnBox {
            anchor,
            head,
            selections: self.selections(),
            revision: self.revision,
        });
        true
    }

    /// 主选区换成 `winc_core` 的字符偏移选区。
    fn core_selection(&self, sel: Selection) -> winc_core::Selection {
        let anchor = self.text[..boundary(&self.text, sel.anchor)]
            .chars()
            .count();
        let head = self.text[..boundary(&self.text, sel.caret)].chars().count();
        winc_core::Selection::new(anchor, head)
    }

    /// 应用 `winc_core::transform` 返回的事务：记成一步撤销，选区使用事务给出的新位置。
    fn apply_core_transaction(&mut self, tx: Option<winc_core::Transaction>) -> bool {
        let Some(tx) = tx else {
            return false;
        };
        if tx.changes.is_empty() {
            return false;
        }
        let original = self.text.clone();
        let mut shift: isize = 0;
        let mut deltas: Vec<Delta> = Vec::with_capacity(tx.changes.len());
        for change in &tx.changes {
            let orig_chars = change.start as isize - shift;
            if orig_chars < 0 {
                return false;
            }
            let from = char_to_byte(&original, orig_chars as usize);
            let to = from + change.removed.len();
            if to > original.len()
                || !original.is_char_boundary(from)
                || !original.is_char_boundary(to)
            {
                return false;
            }
            deltas.push(Delta {
                from,
                removed: original[from..to].to_owned(),
                inserted: change.inserted.clone(),
            });
            shift +=
                change.inserted.chars().count() as isize - change.removed.chars().count() as isize;
        }
        let mut next = String::with_capacity(original.len());
        let mut last = 0;
        for delta in &deltas {
            if delta.from < last {
                return false;
            }
            next.push_str(&original[last..delta.from]);
            next.push_str(&delta.inserted);
            last = delta.from + delta.removed.len();
        }
        next.push_str(&original[last..]);
        let anchor = char_to_byte(&next, tx.after.anchor);
        let caret = char_to_byte(&next, tx.after.head);
        let before = self.selections();
        self.redo.clear();
        self.undo.push(EditOp {
            deltas,
            before,
            after: vec![Selection::new(anchor, caret)],
            kind: OP_OTHER,
        });
        trim_stack(&mut self.undo);
        self.text = next;
        self.anchor = anchor;
        self.caret = caret;
        self.extra.clear();
        self.expand_stack.clear();
        self.goal = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// 光标所在的行和列（从 0 起，列按字符计，不计算 CRLF 中的 `\r`）。
    pub(crate) fn line_col(&self, at: usize) -> (usize, usize) {
        let at = boundary(&self.text, at);
        let before = &self.text[..at];
        let line = before.matches('\n').count();
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        // Caret nằm trong bộ `\r\n` được coi là ở cuối dòng, không phải một cột
        // ảo của ký tự `\r`.
        let line_end = self.line_end(line).max(line_start).min(self.text.len());
        let visible_at = at.clamp(line_start, line_end);
        (line, self.text[line_start..visible_at].chars().count())
    }

    /// 第 `line` 行第 `col` 个字符处的字节偏移；列超出这一行的长度时停在行尾。
    pub(crate) fn offset(&self, line: usize, col: usize) -> usize {
        let mut start = 0;
        for _ in 0..line {
            let Some(relative) = self.text[start..].find('\n') else {
                return self.text.len();
            };
            start += relative + 1;
        }
        let newline = self.text[start..]
            .find('\n')
            .map_or(self.text.len(), |i| start + i);
        let end = if newline > start && self.text.as_bytes()[newline - 1] == b'\r' {
            newline - 1
        } else {
            newline
        };
        let mut seen = 0;
        for (index, _) in self.text[start..end].char_indices() {
            if seen == col {
                return start + index;
            }
            seen += 1;
        }
        end
    }

    /// 光标所在行的长度（字符数，不含换行）。
    #[cfg(test)]
    pub(crate) fn line_len(&self, line: usize) -> usize {
        let start = self.offset(line, 0);
        let end = self.line_end(line);
        self.text[start..end].chars().count()
    }

    /// 第 `line` 行末尾（CRLF thì trước `\r`, LF thì trước `\n`）的字节偏移。
    pub(crate) fn line_end(&self, line: usize) -> usize {
        let start = self.offset(line, 0);
        self.text[start..].find('\n').map_or(self.text.len(), |i| {
            let end = start + i;
            if end > start && self.text.as_bytes()[end - 1] == b'\r' {
                end - 1
            } else {
                end
            }
        })
    }

    /// 选区 `sel` 覆盖的第一行和最后一行（从 0 起，含最后一行）。
    ///
    /// 选区终点正好在下一行行首时，最后一行是上一行。
    fn selected_lines_of(&self, sel: Selection) -> (usize, usize) {
        let (start, end) = (sel.start(), sel.end());
        let (first, _) = self.line_col(start);
        let last_pos = if end > start && self.text[..end].ends_with('\n') {
            end - 1
        } else {
            end
        };
        let (last, _) = self.line_col(last_pos);
        (first, last)
    }

    /// 主选区覆盖的第一行和最后一行。
    fn selected_lines(&self) -> (usize, usize) {
        self.selected_lines_of(self.primary())
    }

    /// 把若干行范围（含首尾行号）合并成互不重叠的块，返回 `(first, last, primary)`。
    fn merged_line_ranges(&self, ranges: &[(usize, usize, bool)]) -> Vec<(usize, usize, bool)> {
        let mut sorted: Vec<(usize, usize, bool)> = ranges.to_vec();
        sorted.sort_by_key(|&(first, last, primary)| (first, usize::from(!primary), last));
        let mut merged: Vec<(usize, usize, bool)> = Vec::new();
        for (first, last, primary) in sorted {
            if let Some(prev) = merged.last_mut()
                && first <= prev.1
            {
                prev.1 = prev.1.max(last);
                prev.2 |= primary;
                continue;
            }
            merged.push((first, last, primary));
        }
        merged
    }

    /// 使最近一条撤销记录不再与后续输入合并。
    fn stop_merge(&mut self) {
        if let Some(last) = self.undo.last_mut()
            && matches!(last.kind, OP_INSERT | OP_BACKSPACE | OP_DELETE)
        {
            last.kind = OP_OTHER;
        }
    }

    /// 在源码的 `from..to` 换成 `text`，记录撤销，并把光标、锚点设成 `after`。
    ///
    /// `after` 为 `None` 时光标停在插入文字之后；`kind` 控制连续的输入、退格是否合并成一步。
    fn edit_range(
        &mut self,
        from: usize,
        to: usize,
        text: &str,
        kind: u8,
        after: Option<(usize, usize)>,
    ) {
        let from = boundary(&self.text, from);
        let to = boundary(&self.text, to).max(from);
        let removed = self.text[from..to].to_owned();
        let default_caret = from + text.len();
        let (after_caret, after_anchor) = after.unwrap_or((default_caret, default_caret));
        let after_sel = Selection::new(after_anchor, after_caret);
        let before = self.selections();
        let mut delta = Delta {
            from,
            removed,
            inserted: text.to_owned(),
        };
        let mut merged = false;

        if let Some(last) = self.undo.last_mut()
            && last.deltas.len() == 1
        {
            let l = &mut last.deltas[0];
            match kind {
                OP_INSERT
                    if last.kind == OP_INSERT
                        && l.removed.is_empty()
                        && l.from + l.inserted.len() == from
                        && to == from
                        && !text.contains('\n')
                        && !l.inserted.contains('\n') =>
                {
                    l.inserted.push_str(text);
                    last.after = vec![after_sel];
                    merged = true;
                }
                OP_BACKSPACE
                    if last.kind == OP_BACKSPACE
                        && l.inserted.is_empty()
                        && text.is_empty()
                        && l.from == to =>
                {
                    l.removed = format!("{}{}", delta.removed, l.removed);
                    l.from -= delta.removed.len();
                    last.after = vec![after_sel];
                    merged = true;
                }
                OP_DELETE
                    if last.kind == OP_DELETE
                        && l.inserted.is_empty()
                        && text.is_empty()
                        && l.from == from =>
                {
                    l.removed.push_str(&delta.removed);
                    last.after = vec![after_sel];
                    merged = true;
                }
                _ => {}
            }
        }

        self.redo.clear();
        if !merged {
            delta.from = from;
            self.undo.push(EditOp {
                deltas: vec![delta],
                before,
                after: vec![after_sel],
                kind,
            });
            trim_stack(&mut self.undo);
        }
        self.text.replace_range(from..to, text);
        self.anchor = after_anchor;
        self.caret = after_caret;
        self.extra.clear();
        self.expand_stack.clear();
        self.goal = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// 同时应用多个位置上的改动（多光标），记录成一条撤销；改动按从后往前写入源码。
    fn apply_sites(&mut self, kind: u8, mut edits: Vec<SiteEdit>) {
        if edits.is_empty() {
            return;
        }
        for e in &mut edits {
            e.from = boundary(&self.text, e.from);
            e.to = boundary(&self.text, e.to).max(e.from);
        }
        edits.sort_by_key(|e| (e.from, e.to));
        // 去掉重叠的改动；主光标的改动优先保留。
        let mut kept: Vec<SiteEdit> = Vec::with_capacity(edits.len());
        for e in edits {
            let conflict = kept.last().is_some_and(|last| {
                e.from < last.to
                    || (last.from == last.to && e.from == last.from)
                    || (e.from == e.to && e.from == last.from)
            });
            if !conflict {
                kept.push(e);
                continue;
            }
            if !e.primary || kept.last().is_some_and(|last| last.primary) {
                continue;
            }
            while let Some(prev) = kept.last() {
                let clash = e.from < prev.to
                    || (prev.from == prev.to && e.from == prev.from)
                    || (e.from == e.to && e.from == prev.from);
                if clash {
                    kept.pop();
                } else {
                    break;
                }
            }
            kept.push(e);
        }
        if kept.is_empty() {
            return;
        }
        let before = self.selections();
        let mut deltas: Vec<Delta> = Vec::with_capacity(kept.len());
        let mut states: Vec<(bool, Selection)> = Vec::with_capacity(kept.len());
        let mut cumulative: isize = 0;
        for e in &kept {
            let base = e.from as isize + cumulative;
            let anchor = (base + e.anchor as isize).max(0) as usize;
            let caret = (base + e.caret as isize).max(0) as usize;
            states.push((e.primary, Selection::new(anchor, caret)));
            cumulative += e.insert.len() as isize - (e.to - e.from) as isize;
            deltas.push(Delta {
                from: e.from,
                removed: self.text[e.from..e.to].to_owned(),
                inserted: e.insert.clone(),
            });
        }
        let primary = states
            .iter()
            .find(|(primary, _)| *primary)
            .or_else(|| states.first())
            .map(|(_, sel)| *sel)
            .unwrap_or_else(|| Selection::caret(0));
        let has_primary = states.iter().any(|(is_primary, _)| *is_primary);
        let mut extra: Vec<Selection> = states
            .iter()
            .filter_map(|(is_primary, sel)| {
                if *is_primary || (!has_primary && *sel == primary) {
                    None
                } else {
                    Some(*sel)
                }
            })
            .collect();
        extra.sort_by_key(|s| (s.start(), s.end()));
        let mut after = Vec::with_capacity(1 + extra.len());
        after.push(primary);
        after.extend(extra);

        let mut merged = false;
        if let Some(last) = self.undo.last_mut() {
            let same_len = last.deltas.len() == deltas.len();
            let mut shifts = Vec::with_capacity(last.deltas.len());
            let mut shift: isize = 0;
            for l in &last.deltas {
                shifts.push(shift);
                shift += l.inserted.len() as isize - l.removed.len() as isize;
            }
            let at = |l: &Delta, shift: isize| (l.from as isize + shift) as usize;
            match kind {
                OP_INSERT
                    if same_len
                        && last.kind == OP_INSERT
                        && deltas.iter().zip(last.deltas.iter().zip(&shifts)).all(
                            |(d, (l, &s))| {
                                d.removed.is_empty()
                                    && l.removed.is_empty()
                                    && !d.inserted.contains('\n')
                                    && !l.inserted.contains('\n')
                                    && at(l, s) + l.inserted.len() == d.from
                            },
                        ) =>
                {
                    for (d, l) in deltas.iter().zip(last.deltas.iter_mut()) {
                        l.inserted.push_str(&d.inserted);
                    }
                    last.after = after.clone();
                    merged = true;
                }
                OP_BACKSPACE
                    if same_len
                        && last.kind == OP_BACKSPACE
                        && deltas.iter().zip(last.deltas.iter().zip(&shifts)).all(
                            |(d, (l, &s))| {
                                d.inserted.is_empty()
                                    && l.inserted.is_empty()
                                    && at(l, s) == d.from + d.removed.len()
                            },
                        ) =>
                {
                    for (d, l) in deltas.iter().zip(last.deltas.iter_mut()) {
                        l.removed = format!("{}{}", d.removed, l.removed);
                        l.from -= d.removed.len();
                    }
                    last.after = after.clone();
                    merged = true;
                }
                OP_DELETE
                    if same_len
                        && last.kind == OP_DELETE
                        && deltas.iter().zip(last.deltas.iter().zip(&shifts)).all(
                            |(d, (l, &s))| {
                                d.inserted.is_empty() && l.inserted.is_empty() && at(l, s) == d.from
                            },
                        ) =>
                {
                    for (d, l) in deltas.iter().zip(last.deltas.iter_mut()) {
                        l.removed.push_str(&d.removed);
                    }
                    last.after = after.clone();
                    merged = true;
                }
                _ => {}
            }
        }

        for e in kept.iter().rev() {
            self.text.replace_range(e.from..e.to, &e.insert);
        }
        self.redo.clear();
        if !merged {
            self.undo.push(EditOp {
                deltas,
                before,
                after: after.clone(),
                kind,
            });
            trim_stack(&mut self.undo);
        }
        self.install_selections(primary, after[1..].to_vec());
        self.expand_stack.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    /// 复制用的文字和是否是整行复制：有选区时是选中的文字；没有选区时是光标所在整行
    /// （含换行符，最后一行没有换行符时补一个），供整行粘贴识别。
    pub(crate) fn copy_text(&self) -> (String, bool) {
        if self.has_multi() {
            let mut parts: Vec<String> = Vec::new();
            let mut whole = true;
            for sel in self.selections() {
                if !sel.is_empty() {
                    whole = false;
                    parts.push(self.text[sel.start()..sel.end()].to_owned());
                } else {
                    let (line, _) = self.line_col(sel.caret);
                    let start = self.offset(line, 0);
                    let end = self.line_end(line);
                    let mut content = self.text[start..end].to_owned();
                    content.push('\n');
                    parts.push(content);
                }
            }
            if whole {
                return (parts.concat(), true);
            }
            return (parts.join("\n"), false);
        }
        if self.has_selection() {
            return (self.text[self.selection()].to_owned(), false);
        }
        let (line, _) = self.line_col(self.caret);
        let start = self.offset(line, 0);
        let end = self.line_end(line);
        let mut content = self.text[start..end].to_owned();
        if self.text[end..].starts_with('\n') || end == self.text.len() {
            content.push('\n');
        }
        (content, true)
    }

    /// 剪切：有选区时删除选区；没有选区时删除整行（多光标时逐个处理）。
    pub(crate) fn cut(&mut self) {
        if self.has_multi() {
            let sels = self.selections();
            let all_empty = sels.iter().all(|s| s.is_empty());
            if all_empty {
                self.delete_lines_at(&sels);
            } else {
                self.replace("");
            }
            return;
        }
        if self.has_selection() {
            self.replace("");
        } else {
            self.delete_line();
        }
    }

    /// 撤销单元格内最近一次编辑，没有可撤销的编辑时返回 `false`。
    pub(crate) fn undo(&mut self) -> bool {
        let Some(op) = self.undo.pop() else {
            return false;
        };
        let mut shift: isize = 0;
        let mut shifts = Vec::with_capacity(op.deltas.len());
        for d in &op.deltas {
            shifts.push(shift);
            shift += d.inserted.len() as isize - d.removed.len() as isize;
        }
        for (d, &s) in op.deltas.iter().zip(&shifts).rev() {
            let from = (d.from as isize + s) as usize;
            self.text
                .replace_range(from..from + d.inserted.len(), &d.removed);
        }
        let primary = op.before[0];
        let extra = op.before[1..].to_vec();
        self.install_selections(primary, extra);
        self.expand_stack.clear();
        self.revision = self.revision.wrapping_add(1);
        self.redo.push(op);
        trim_stack(&mut self.redo);
        true
    }

    /// 重做单元格内最近一次撤销的编辑，没有可重做的编辑时返回 `false`。
    pub(crate) fn redo(&mut self) -> bool {
        let Some(op) = self.redo.pop() else {
            return false;
        };
        let mut shift: isize = 0;
        for d in &op.deltas {
            let from = (d.from as isize + shift) as usize;
            self.text
                .replace_range(from..from + d.removed.len(), &d.inserted);
            shift += d.inserted.len() as isize - d.removed.len() as isize;
        }
        let primary = op.after[0];
        let extra = op.after[1..].to_vec();
        self.install_selections(primary, extra);
        self.expand_stack.clear();
        self.revision = self.revision.wrapping_add(1);
        self.undo.push(op);
        trim_stack(&mut self.undo);
        true
    }

    /// 设置光标位置；`extend` 为真时保留锚点（扩展选区）。
    pub(crate) fn move_to(&mut self, at: usize, extend: bool) {
        self.ensure_single();
        self.stop_merge();
        self.caret = boundary(&self.text, at);
        if !extend {
            self.anchor = self.caret;
        }
        self.goal = None;
    }

    fn step_left(&self, at: usize) -> usize {
        self.text[..at]
            .chars()
            .next_back()
            .map_or(0, |c| at - c.len_utf8())
    }

    fn step_right(&self, at: usize) -> usize {
        self.text[at..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| at + c.len_utf8())
    }

    /// 把移动命令算出的各选区写回（收起多余选区、去重）；`extend` 为假时锚点跟着光标。
    fn apply_moves(&mut self, extend: bool, targets: Vec<Selection>) {
        let mut iter = targets.into_iter();
        let Some(mut primary) = iter.next() else {
            return;
        };
        if !extend {
            primary = Selection::caret(primary.caret);
        }
        let extra: Vec<Selection> = iter
            .map(|s| if extend { s } else { Selection::caret(s.caret) })
            .collect();
        self.stop_merge();
        self.install_selections(primary, extra);
    }

    /// 向左移动一个字符；有选区时先收起选区。
    pub(crate) fn left(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| {
                    if !extend && !s.is_empty() {
                        return Selection::caret(s.start());
                    }
                    let at = self.step_left(s.caret);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        if !extend && self.has_selection() {
            self.move_to(self.selection().start, false);
            return;
        }
        let at = self.step_left(self.caret);
        self.move_to(at, extend);
    }

    /// 向右移动一个字符；有选区时先收起选区。
    pub(crate) fn right(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| {
                    if !extend && !s.is_empty() {
                        return Selection::caret(s.end());
                    }
                    let at = self.step_right(s.caret);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        if !extend && self.has_selection() {
            self.move_to(self.selection().end, false);
            return;
        }
        let at = self.step_right(self.caret);
        self.move_to(at, extend);
    }

    /// `at` 处前一个词的起点（见 [`CellEdit::word_left`]）。
    fn prev_word(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while at > 0 && !self.text.is_char_boundary(at) {
            at -= 1;
        }
        if at == 0 {
            return 0;
        }
        let mut class = self.text[..at].chars().next_back().map_or(0, word_class);
        if class == 0 {
            while at > 0 {
                let c = self.text[..at].chars().next_back().unwrap_or(' ');
                if word_class(c) != 0 {
                    break;
                }
                at -= c.len_utf8();
            }
            if at == 0 {
                return 0;
            }
            class = self.text[..at].chars().next_back().map_or(0, word_class);
        }
        while at > 0 {
            let c = self.text[..at].chars().next_back().unwrap_or(' ');
            if word_class(c) != class {
                break;
            }
            at -= c.len_utf8();
        }
        at
    }

    /// `at` 处后一个词的终点（见 [`CellEdit::word_right`]）。
    fn next_word(&self, at: usize) -> usize {
        let len = self.text.len();
        let mut at = at.min(len);
        while at < len && !self.text.is_char_boundary(at) {
            at += 1;
        }
        if at >= len {
            return len;
        }
        let mut class = self.text[at..].chars().next().map_or(0, word_class);
        if class == 0 {
            while at < len {
                let Some(c) = self.text[at..].chars().next() else {
                    break;
                };
                if word_class(c) != 0 {
                    break;
                }
                at += c.len_utf8();
            }
            if at >= len {
                return len;
            }
            class = self.text[at..].chars().next().map_or(0, word_class);
        }
        while at < len {
            let Some(c) = self.text[at..].chars().next() else {
                break;
            };
            if word_class(c) != class {
                break;
            }
            at += c.len_utf8();
        }
        at
    }

    /// 向左移动一个词；有选区时先收起选区。
    ///
    /// 词按字符类别划分：空白、标点和词（字母、数字、`_`）各算一段。点号等标点单独作为
    /// 一段，因此 `sklearn.feature_extraction` 会在各段之间停住，而不是一次跳过整串。
    pub(crate) fn word_left(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| {
                    if !extend && !s.is_empty() {
                        return Selection::caret(s.start());
                    }
                    let at = self.prev_word(s.caret);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        if !extend && self.has_selection() {
            self.move_to(self.selection().start, false);
            return;
        }
        let at = self.prev_word(self.caret);
        self.move_to(at, extend);
    }

    /// 向右移动一个词；有选区时先收起选区。
    ///
    /// 规则与 [`CellEdit::word_left`] 相反：在当前字符所属的那一段（空白、标点或词）内走到
    /// 段尾；从空白开始则先跳过空白，再走到下一段的段尾。
    pub(crate) fn word_right(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| {
                    if !extend && !s.is_empty() {
                        return Selection::caret(s.end());
                    }
                    let at = self.next_word(s.caret);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        if !extend && self.has_selection() {
            self.move_to(self.selection().end, false);
            return;
        }
        let at = self.next_word(self.caret);
        self.move_to(at, extend);
    }

    /// 向上移动一行，尽量停在开始移动时的列上。
    pub(crate) fn up(&mut self, extend: bool) {
        if self.has_multi() {
            let last = self.line_col(self.text.len()).0;
            let mut goals = Vec::new();
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let (line, col) = self.line_col(s.caret);
                    let goal = if i == 0 {
                        self.goal.unwrap_or(col)
                    } else {
                        col
                    };
                    goals.push(goal);
                    let at = self.offset(line.saturating_sub(1).min(last), goal);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            self.goal = goals.first().copied();
            return;
        }
        let (line, col) = self.line_col(self.caret);
        let goal = self.goal.unwrap_or(col);
        let at = if line == 0 {
            self.offset(0, goal)
        } else {
            self.offset(line - 1, goal)
        };
        self.caret = at;
        if !extend {
            self.anchor = self.caret;
        }
        self.goal = Some(goal);
        self.stop_merge();
    }

    /// 向下移动一行，尽量停在开始移动时的列上。
    pub(crate) fn down(&mut self, extend: bool) {
        if self.has_multi() {
            let last = self.line_col(self.text.len()).0;
            let mut goals = Vec::new();
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let (line, col) = self.line_col(s.caret);
                    let goal = if i == 0 {
                        self.goal.unwrap_or(col)
                    } else {
                        col
                    };
                    goals.push(goal);
                    let at = self.offset((line + 1).min(last), goal);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            self.goal = goals.first().copied();
            return;
        }
        let (line, col) = self.line_col(self.caret);
        let goal = self.goal.unwrap_or(col);
        let at = self.offset(line + 1, goal);
        self.caret = at;
        if !extend {
            self.anchor = self.caret;
        }
        self.goal = Some(goal);
        self.stop_merge();
    }

    fn home_target(&self, caret: usize) -> usize {
        let (line, _) = self.line_col(caret);
        let start = self.offset(line, 0);
        let end = self.line_end(line);
        let first = self.text[start..end]
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map_or(start, |(i, _)| start + i);
        if caret == first { start } else { first }
    }

    /// `Home`：先到本行第一个非空白字符，已经在那里时回到第 0 列。
    pub(crate) fn home(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| {
                    let at = self.home_target(s.caret);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        let target = self.home_target(self.caret);
        self.move_to(target, extend);
    }

    /// `Ctrl+Home`：移到单元格开头。
    pub(crate) fn doc_start(&mut self, extend: bool) {
        if self.has_multi() {
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| Selection::new(if extend { s.anchor } else { 0 }, 0))
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        self.move_to(0, extend);
    }

    /// `Ctrl+End`：移到单元格末尾。
    pub(crate) fn doc_end(&mut self, extend: bool) {
        if self.has_multi() {
            let end = self.text.len();
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .map(|s| Selection::new(if extend { s.anchor } else { end }, end))
                .collect();
            self.apply_moves(extend, targets);
            return;
        }
        let end = self.text.len();
        self.move_to(end, extend);
    }

    /// 向上或向下翻 `lines` 行，保留开始的列。
    pub(crate) fn page(&mut self, lines: usize, down: bool, extend: bool) {
        if self.has_multi() {
            let last = self.line_col(self.text.len()).0;
            let mut goals = Vec::new();
            let targets: Vec<Selection> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let (line, col) = self.line_col(s.caret);
                    let goal = if i == 0 {
                        self.goal.unwrap_or(col)
                    } else {
                        col
                    };
                    goals.push(goal);
                    let target = if down {
                        line.saturating_add(lines).min(last)
                    } else {
                        line.saturating_sub(lines)
                    };
                    let at = self.offset(target, goal);
                    Selection::new(if extend { s.anchor } else { at }, at)
                })
                .collect();
            self.apply_moves(extend, targets);
            self.goal = goals.first().copied();
            return;
        }
        let (line, col) = self.line_col(self.caret);
        let goal = self.goal.unwrap_or(col);
        let last = self.line_col(self.text.len()).0;
        let target = if down {
            line.saturating_add(lines).min(last)
        } else {
            line.saturating_sub(lines)
        };
        let at = self.offset(target, goal);
        self.caret = at;
        if !extend {
            self.anchor = at;
        }
        self.goal = Some(goal);
        self.stop_merge();
    }

    /// 选中 `at` 处的一个词（连续同类字符：空白、标点或词）。
    pub(crate) fn select_word_at(&mut self, at: usize) {
        self.ensure_single();
        self.stop_merge();
        if self.text.is_empty() {
            self.anchor = 0;
            self.caret = 0;
            return;
        }
        let at = boundary(&self.text, at);
        let prev = self.text[..at].chars().next_back();
        let cur = self.text[at..].chars().next();
        let pick_prev = match (prev, cur) {
            (None, _) => false,
            (_, None) => true,
            (Some(p), Some(c)) => word_class(p) == 2 && word_class(c) != 2,
        };
        let mut start = at;
        let mut end;
        let class = if pick_prev {
            let c = prev.unwrap_or(' ');
            start -= c.len_utf8();
            end = start;
            word_class(c)
        } else if let Some(c) = cur {
            end = at + c.len_utf8();
            word_class(c)
        } else {
            self.anchor = at;
            self.caret = at;
            return;
        };
        while start > 0 {
            let Some(c) = self.text[..start].chars().next_back() else {
                break;
            };
            if word_class(c) != class {
                break;
            }
            start -= c.len_utf8();
        }
        while end < self.text.len() {
            let Some(c) = self.text[end..].chars().next() else {
                break;
            };
            if word_class(c) != class {
                break;
            }
            end += c.len_utf8();
        }
        self.anchor = start;
        self.caret = end;
        self.goal = None;
    }

    /// 选中 `at` 所在整行（不含行尾换行符）。
    pub(crate) fn select_line_at(&mut self, at: usize) {
        self.ensure_single();
        self.stop_merge();
        let (line, _) = self.line_col(at);
        self.anchor = self.offset(line, 0);
        self.caret = self.line_end(line);
        self.goal = None;
    }

    /// `Ctrl+L`：选中当前行（含行尾换行符）；重复执行时每次向下多选一行。
    pub(crate) fn select_line(&mut self) {
        self.ensure_single();
        self.stop_merge();
        if self.has_selection() && self.anchor < self.caret {
            let (first, _) = self.line_col(self.anchor);
            let at_start = self.anchor == self.offset(first, 0);
            let range = self.selection();
            let (end_line, end_col) = self.line_col(self.caret);
            if at_start && end_col == 0 && range.end > range.start {
                let mut end = self.line_end(end_line);
                if self.text[end..].starts_with('\n') {
                    end += 1;
                }
                self.caret = end;
                self.goal = None;
                return;
            }
        }
        let (line, _) = self.line_col(self.caret);
        let start = self.offset(line, 0);
        let mut end = self.line_end(line);
        if self.text[end..].starts_with('\n') {
            end += 1;
        }
        self.anchor = start;
        self.caret = end;
        self.goal = None;
    }

    /// 选中全部文字。
    pub(crate) fn select_all(&mut self) {
        self.ensure_single();
        self.stop_merge();
        self.anchor = 0;
        self.caret = self.text.len();
        self.goal = None;
    }

    /// 在所有选区上同时做替换（多光标），`kind` 决定能否与上次输入合并。
    fn replace_all(&mut self, text: &str, kind: u8) {
        let edits: Vec<SiteEdit> = self
            .selections()
            .into_iter()
            .enumerate()
            .map(|(i, s)| SiteEdit {
                from: s.start(),
                to: s.end(),
                insert: text.to_owned(),
                anchor: text.len(),
                caret: text.len(),
                primary: i == 0,
            })
            .collect();
        self.apply_sites(kind, edits);
    }

    /// 用 `text` 替换选区（没有选区时插入到光标处），光标停在插入的文字之后。
    pub(crate) fn replace(&mut self, text: &str) {
        if self.has_multi() {
            self.replace_all(text, OP_OTHER);
            return;
        }
        let range = self.selection();
        self.edit_range(range.start, range.end, text, OP_OTHER, None);
    }

    /// 键入一个字或一段文字（来自键盘）：连续输入合并为一步撤销；有选区时替换选区。
    pub(crate) fn insert_typed(&mut self, text: &str) {
        if self.has_multi() {
            self.replace_all(text, OP_INSERT);
            return;
        }
        if self.has_selection() {
            self.replace(text);
        } else {
            self.edit_range(self.caret, self.caret, text, OP_INSERT, None);
        }
    }

    /// 输入文字并处理括号、引号的自动配对；返回是否由配对/跳过处理。
    ///
    /// 规则与编辑区一致：有选区时用一对符号包住选区；左半边后是空白、结尾或成对符号时补上
    /// 右半边并把光标放在中间；右半边已在光标后时直接跳过。设置中关掉的字符组不处理。
    pub(crate) fn insert_auto(&mut self, text: &str, pairs: AutoPairs) -> bool {
        if self.has_multi() {
            self.insert_typed(text);
            return false;
        }
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            self.insert_typed(text);
            return false;
        };
        let group = match c {
            '(' | ')' | '[' | ']' | '{' | '}' => Some(AutoPair::Brackets),
            '"' | '\'' | '`' => Some(AutoPair::Quotes),
            _ => None,
        };
        if group.is_some_and(|g| !pairs.enabled(g)) {
            self.insert_typed(text);
            return false;
        }
        let wrapping = self.has_selection();
        let close = match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '"' | '\'' | '`' => Some(c),
            _ => None,
        };
        if !wrapping {
            let next = self.text[self.caret..].chars().next();
            let closing = matches!(c, ')' | ']' | '}' | '"' | '\'' | '`');
            if closing && next == Some(c) {
                let at = self.caret + c.len_utf8();
                self.move_to(at, false);
                return true;
            }
            if let Some(close) = close {
                if matches!(c, '"' | '\'' | '`') {
                    let prev = self.text[..self.caret].chars().next_back();
                    let after_word = prev.is_some_and(|p| p.is_alphanumeric() || p == '_');
                    if after_word || prev == Some(c) {
                        self.insert_typed(text);
                        return false;
                    }
                }
                let next = self.text[self.caret..].chars().next();
                let gap = matches!(
                    next,
                    None | Some(
                        ' ' | '\t'
                            | '\n'
                            | '\r'
                            | ')'
                            | ']'
                            | '}'
                            | ','
                            | ';'
                            | ':'
                            | '.'
                            | '"'
                            | '\''
                            | '`'
                    )
                );
                if gap {
                    let pair = format!("{c}{close}");
                    let at = self.caret + c.len_utf8();
                    self.edit_range(self.caret, self.caret, &pair, OP_OTHER, Some((at, at)));
                    return true;
                }
            }
            self.insert_typed(text);
            return false;
        }
        if let Some(close) = close {
            let range = self.selection();
            let inner = self.text[range.clone()].to_owned();
            let replacement = format!("{c}{inner}{close}");
            let inner_start = range.start + c.len_utf8();
            let inner_end = inner_start + inner.len();
            self.edit_range(
                range.start,
                range.end,
                &replacement,
                OP_OTHER,
                Some((inner_end, inner_start)),
            );
            true
        } else {
            self.replace(text);
            false
        }
    }

    /// 删除选区；没有选区时删除光标前的一个字符。
    #[allow(dead_code)]
    pub(crate) fn backspace(&mut self) {
        self.backspace_with(false);
    }

    /// 删除选区；`word` 为真且没有选区时删除光标前的一个词。
    pub(crate) fn backspace_with(&mut self, word: bool) {
        if self.has_multi() {
            let sels = self.selections();
            let edits: Vec<SiteEdit> = sels
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let (from, to) = if !s.is_empty() {
                        (s.start(), s.end())
                    } else {
                        let caret = s.caret;
                        let from = if word {
                            self.prev_word(caret)
                        } else {
                            self.step_left(caret)
                        };
                        if from == caret {
                            return None;
                        }
                        (from, caret)
                    };
                    Some(SiteEdit {
                        from,
                        to,
                        insert: String::new(),
                        anchor: 0,
                        caret: 0,
                        primary: i == 0,
                    })
                })
                .collect();
            let kind = if word { OP_OTHER } else { OP_BACKSPACE };
            self.apply_sites(kind, edits);
            return;
        }
        if self.has_selection() {
            self.replace("");
            return;
        }
        if self.caret == 0 {
            return;
        }
        let from = if word {
            self.prev_word(self.caret)
        } else {
            self.text[..self.caret]
                .chars()
                .next_back()
                .map_or(0, |c| self.caret - c.len_utf8())
        };
        if from == self.caret {
            return;
        }
        let kind = if word { OP_OTHER } else { OP_BACKSPACE };
        self.edit_range(from, self.caret, "", kind, Some((from, from)));
    }

    /// 删除选区；没有选区时删除光标后的一个字符。
    #[allow(dead_code)]
    pub(crate) fn delete(&mut self) {
        self.delete_with(false);
    }

    /// 删除选区；`word` 为真且没有选区时删除光标后的一个词。
    pub(crate) fn delete_with(&mut self, word: bool) {
        if self.has_multi() {
            let sels = self.selections();
            let edits: Vec<SiteEdit> = sels
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let (from, to) = if !s.is_empty() {
                        (s.start(), s.end())
                    } else {
                        let caret = s.caret;
                        let to = if word {
                            self.next_word(caret)
                        } else {
                            self.step_right(caret)
                        };
                        if to == caret {
                            return None;
                        }
                        (caret, to)
                    };
                    Some(SiteEdit {
                        from,
                        to,
                        insert: String::new(),
                        anchor: 0,
                        caret: 0,
                        primary: i == 0,
                    })
                })
                .collect();
            let kind = if word { OP_OTHER } else { OP_DELETE };
            self.apply_sites(kind, edits);
            return;
        }
        if self.has_selection() {
            self.replace("");
            return;
        }
        let to = if word {
            self.next_word(self.caret)
        } else {
            let Some(c) = self.text[self.caret..].chars().next() else {
                return;
            };
            self.caret + c.len_utf8()
        };
        if to == self.caret {
            return;
        }
        let kind = if word { OP_OTHER } else { OP_DELETE };
        self.edit_range(self.caret, to, "", kind, Some((self.caret, self.caret)));
    }

    /// 删除光标到行首的文字。
    pub(crate) fn delete_to_line_start(&mut self) {
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let (from, to) = if !s.is_empty() {
                        (s.start(), s.end())
                    } else {
                        let (line, _) = self.line_col(s.caret);
                        let from = self.offset(line, 0);
                        if from >= s.caret {
                            return None;
                        }
                        (from, s.caret)
                    };
                    Some(SiteEdit {
                        from,
                        to,
                        insert: String::new(),
                        anchor: 0,
                        caret: 0,
                        primary: i == 0,
                    })
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        if self.has_selection() {
            self.replace("");
            return;
        }
        let (line, _) = self.line_col(self.caret);
        let from = self.offset(line, 0);
        if from < self.caret {
            self.edit_range(from, self.caret, "", OP_OTHER, Some((from, from)));
        }
    }

    /// 删除光标到行尾的文字；光标在行尾时删除换行符。
    pub(crate) fn delete_to_line_end(&mut self) {
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let (from, to) = if !s.is_empty() {
                        (s.start(), s.end())
                    } else {
                        let (line, _) = self.line_col(s.caret);
                        let end = self.line_end(line);
                        let to = if self.text[end..].starts_with('\n') {
                            end + 1
                        } else {
                            end
                        };
                        if to <= s.caret {
                            return None;
                        }
                        (s.caret, to)
                    };
                    Some(SiteEdit {
                        from,
                        to,
                        insert: String::new(),
                        anchor: 0,
                        caret: 0,
                        primary: i == 0,
                    })
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        if self.has_selection() {
            self.replace("");
            return;
        }
        let (line, _) = self.line_col(self.caret);
        let end = self.line_end(line);
        let to = if self.text[end..].starts_with('\n') {
            end + 1
        } else {
            end
        };
        if to > self.caret {
            self.edit_range(self.caret, to, "", OP_OTHER, Some((self.caret, self.caret)));
        }
    }

    /// 某个选区（含选区覆盖的各行）对应的整行删除范围。
    fn line_delete_block(&self, sel: Selection) -> Option<(usize, usize)> {
        let (first, last) = self.selected_lines_of(sel);
        let mut from = self.offset(first, 0);
        let mut to = self.line_end(last);
        if self.text[to..].starts_with('\n') {
            to += 1;
        } else if from > 0 && self.text[..from].ends_with('\n') {
            from -= 1;
        }
        (from < to).then_some((from, to))
    }

    /// 删除选区覆盖的行（没有选区时为光标所在行），包括行尾换行符。
    pub(crate) fn delete_line(&mut self) {
        if self.has_multi() {
            let sels = self.selections();
            self.delete_lines_at(&sels);
            return;
        }
        let Some((from, to)) = self.line_delete_block(self.primary()) else {
            return;
        };
        self.edit_range(from, to, "", OP_OTHER, None);
    }

    /// 多光标时删除每个选区对应的行（重叠的合并成一次删除）。
    fn delete_lines_at(&mut self, sels: &[Selection]) {
        let raw: Vec<(usize, usize, bool)> = sels
            .iter()
            .enumerate()
            .filter_map(|(i, s)| self.line_delete_block(*s).map(|(a, b)| (a, b, i == 0)))
            .collect();
        if raw.is_empty() {
            return;
        }
        let mut sorted = raw.clone();
        sorted.sort_by_key(|&(a, b, primary)| (a, usize::from(!primary), b));
        let mut blocks: Vec<(usize, usize, bool)> = Vec::new();
        for (a, b, primary) in sorted {
            if let Some(last) = blocks.last_mut()
                && a <= last.1
            {
                last.1 = last.1.max(b);
                last.2 |= primary;
                continue;
            }
            blocks.push((a, b, primary));
        }
        let mut edits: Vec<SiteEdit> = blocks
            .iter()
            .map(|&(from, to, primary)| SiteEdit {
                from,
                to,
                insert: String::new(),
                anchor: 0,
                caret: 0,
                primary,
            })
            .collect();
        // 每个被合并的主选区都要有对应的主标记；上面已按包含关系处理。
        if !edits.iter().any(|e| e.primary) {
            if let Some(first) = edits.first_mut() {
                first.primary = true;
            }
        }
        let _ = &mut edits;
        self.apply_sites(OP_OTHER, edits);
    }

    /// 把选区覆盖的行（没有选区时为光标所在行）与上一行或下一行交换。
    pub(crate) fn move_lines(&mut self, down: bool) {
        self.ensure_single();
        let (first, last) = self.selected_lines();
        let last_line = self.line_col(self.text.len()).0;
        if down {
            if last >= last_line {
                return;
            }
        } else if first == 0 {
            return;
        }
        let (caret_line, caret_col) = self.line_col(self.caret);
        let (anchor_line, anchor_col) = self.line_col(self.anchor);
        let shift = |line: usize| -> usize {
            if down {
                if (first..=last).contains(&line) {
                    line + 1
                } else if line == last + 1 {
                    first
                } else {
                    line
                }
            } else if line == first {
                last
            } else if line > first && line <= last {
                line - 1
            } else {
                line
            }
        };
        let block_start = self.offset(first, 0);
        if down {
            let next_start = self.offset(last + 1, 0);
            let next_end = if last + 1 < last_line {
                self.offset(last + 2, 0)
            } else {
                self.text.len()
            };
            let block_text = self.text[block_start..next_start].to_owned();
            let next_text = self.text[next_start..next_end].to_owned();
            let replacement = if next_text.ends_with('\n') {
                format!("{next_text}{block_text}")
            } else {
                let block = block_text.strip_suffix('\n').unwrap_or(&block_text);
                format!("{next_text}\n{block}")
            };
            self.edit_range(block_start, next_end, &replacement, OP_OTHER, None);
        } else {
            let prev_start = self.offset(first - 1, 0);
            let block_end = if last + 1 <= last_line {
                self.offset(last + 1, 0)
            } else {
                self.text.len()
            };
            let prev_text = self.text[prev_start..block_start].to_owned();
            let block_text = self.text[block_start..block_end].to_owned();
            let replacement = if block_text.ends_with('\n') {
                format!("{block_text}{prev_text}")
            } else {
                let prev = prev_text.strip_suffix('\n').unwrap_or(&prev_text);
                format!("{block_text}\n{prev}")
            };
            self.edit_range(prev_start, block_end, &replacement, OP_OTHER, None);
        }
        self.caret = self.offset(shift(caret_line), caret_col);
        self.anchor = self.offset(shift(anchor_line), anchor_col);
        self.goal = None;
    }

    /// 把选区覆盖的行（没有选区时为光标所在行）复制到下方或上方。
    pub(crate) fn copy_lines(&mut self, down: bool) {
        self.ensure_single();
        let (first, last) = self.selected_lines();
        let (caret_line, caret_col) = self.line_col(self.caret);
        let (anchor_line, anchor_col) = self.line_col(self.anchor);
        let block_start = self.offset(first, 0);
        let block_end = self.line_end(last);
        let block = self.text[block_start..block_end].to_owned();
        if down {
            let inserted = format!("\n{block}");
            self.edit_range(block_end, block_end, &inserted, OP_OTHER, None);
            self.caret = self.offset(caret_line, caret_col);
            self.anchor = self.offset(anchor_line, anchor_col);
        } else {
            let inserted = format!("{block}\n");
            self.edit_range(block_start, block_start, &inserted, OP_OTHER, None);
            let added = block.matches('\n').count() + 1;
            let shift = |line: usize| if line >= first { line + added } else { line };
            self.caret = self.offset(shift(caret_line), caret_col);
            self.anchor = self.offset(shift(anchor_line), anchor_col);
        }
        self.goal = None;
    }

    /// 在光标所在行的下方或上方开一个新行，光标移到新行。
    pub(crate) fn open_line(&mut self, below: bool) {
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let (line, _) = self.line_col(s.caret);
                    let start = self.offset(line, 0);
                    let end = self.line_end(line);
                    let (at, local) = if below { (end, 1) } else { (start, 0) };
                    SiteEdit {
                        from: at,
                        to: at,
                        insert: "\n".to_owned(),
                        anchor: local,
                        caret: local,
                        primary: i == 0,
                    }
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let (line, _) = self.line_col(self.caret);
        let start = self.offset(line, 0);
        let end = self.line_end(line);
        if below {
            self.edit_range(end, end, "\n", OP_OTHER, None);
        } else {
            self.edit_range(start, start, "\n", OP_OTHER, Some((start, start)));
        }
    }

    /// 把选区内（没有选区时为当前行和下一行）的行连接起来。
    pub(crate) fn join_lines(&mut self) {
        if self.has_multi() {
            let last_line = self.line_col(self.text.len()).0;
            let mut ranges = Vec::new();
            for (i, s) in self.selections().iter().enumerate() {
                let (first, selected_last) = self.selected_lines_of(*s);
                let mut last = selected_last;
                if last == first {
                    if first >= last_line {
                        continue;
                    }
                    last = first + 1;
                }
                ranges.push((first, last, i == 0));
            }
            let edits: Vec<SiteEdit> = self
                .merged_line_ranges(&ranges)
                .into_iter()
                .filter_map(|(first, last, primary)| {
                    let first_end = self.line_end(first);
                    let last_end = self.line_end(last);
                    if first_end >= last_end {
                        return None;
                    }
                    let mut joined = String::new();
                    for line in first + 1..=last {
                        let start = self.offset(line, 0);
                        let end = self.line_end(line);
                        joined.push_str(self.text[start..end].trim_start_matches([' ', '\t']));
                    }
                    let len = joined.len();
                    Some(SiteEdit {
                        from: first_end,
                        to: last_end,
                        insert: joined,
                        anchor: len,
                        caret: len,
                        primary,
                    })
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let (first, selected_last) = self.selected_lines();
        let last_line = self.line_col(self.text.len()).0;
        let mut last = selected_last;
        if last == first {
            if first >= last_line {
                return;
            }
            last = first + 1;
        }
        let first_end = self.line_end(first);
        let last_end = self.line_end(last);
        let mut joined = String::new();
        for line in first + 1..=last {
            let start = self.offset(line, 0);
            let end = self.line_end(line);
            joined.push_str(self.text[start..end].trim_start_matches([' ', '\t']));
        }
        self.edit_range(first_end, last_end, &joined, OP_OTHER, None);
    }

    /// 给 `first..=last` 行的内容加上或去掉行注释，返回重写后的文字（没有非空行时 `None`）。
    fn line_comment_rebuild(&self, first: usize, last: usize, prefix: &str) -> Option<String> {
        let mut any = false;
        let mut all_commented = true;
        let mut rebuilt = String::new();
        for line in first..=last {
            let start = self.offset(line, 0);
            let end = self.line_end(line);
            let content = &self.text[start..end];
            if content.trim().is_empty() {
                continue;
            }
            any = true;
            let indent_len = content.len() - content.trim_start().len();
            let (_, rest) = content.split_at(indent_len);
            if !rest.starts_with(prefix) {
                all_commented = false;
            }
        }
        if !any {
            return None;
        }
        for line in first..=last {
            if line > first {
                rebuilt.push('\n');
            }
            let start = self.offset(line, 0);
            let end = self.line_end(line);
            let content = &self.text[start..end];
            if content.trim().is_empty() {
                rebuilt.push_str(content);
                continue;
            }
            let indent_len = content.len() - content.trim_start().len();
            let (indent, rest) = content.split_at(indent_len);
            if all_commented {
                let after = rest.strip_prefix(prefix).unwrap_or(rest);
                let after = after.strip_prefix(' ').unwrap_or(after);
                rebuilt.push_str(indent);
                rebuilt.push_str(after);
            } else {
                rebuilt.push_str(indent);
                rebuilt.push_str(prefix);
                rebuilt.push(' ');
                rebuilt.push_str(rest);
            }
        }
        Some(rebuilt)
    }

    /// 用前缀 `prefix` 给选中的各行（或光标所在行）加上或去掉行注释。
    pub(crate) fn toggle_line_comment(&mut self, prefix: &str) {
        if self.has_multi() {
            let ranges: Vec<(usize, usize, bool)> = self
                .selections()
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let (first, last) = self.selected_lines_of(*s);
                    (first, last, i == 0)
                })
                .collect();
            let edits: Vec<SiteEdit> = self
                .merged_line_ranges(&ranges)
                .into_iter()
                .filter_map(|(first, last, primary)| {
                    let rebuilt = self.line_comment_rebuild(first, last, prefix)?;
                    let from = self.offset(first, 0);
                    let to = self.line_end(last);
                    let caret = rebuilt.len();
                    Some(SiteEdit {
                        from,
                        to,
                        insert: rebuilt,
                        anchor: 0,
                        caret,
                        primary,
                    })
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let (first, last) = self.selected_lines();
        let Some(rebuilt) = self.line_comment_rebuild(first, last, prefix) else {
            return;
        };
        let from = self.offset(first, 0);
        let to = self.line_end(last);
        let caret = from + rebuilt.len();
        self.edit_range(from, to, &rebuilt, OP_OTHER, Some((caret, from)));
    }

    /// 用 `open`/`close` 包住 `from..to`，已经包住时去掉，返回替换后的文字。
    fn block_comment_replace(&self, from: usize, to: usize, open: &str, close: &str) -> String {
        let inner = &self.text[from..to];
        let lead = inner.len() - inner.trim_start().len();
        let trail = inner.len() - inner.trim_end().len();
        let core = &inner[lead..inner.len() - trail];
        if core.len() >= open.len() + close.len() && core.starts_with(open) && core.ends_with(close)
        {
            let mut body = &core[open.len()..core.len() - close.len()];
            body = body.strip_prefix(' ').unwrap_or(body);
            body = body.strip_suffix(' ').unwrap_or(body);
            format!(
                "{}{}{}",
                &inner[..lead],
                body,
                &inner[inner.len() - trail..]
            )
        } else {
            format!("{open} {inner} {close}")
        }
    }

    /// 用 `open`/`close` 包住所选文字（没有选区时为当前行），已经包住时去掉。
    pub(crate) fn toggle_block_comment(&mut self, open: &str, close: &str) {
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let (from, to) = if !s.is_empty() {
                        (s.start(), s.end())
                    } else {
                        let (line, _) = self.line_col(s.caret);
                        (self.offset(line, 0), self.line_end(line))
                    };
                    if from >= to {
                        return None;
                    }
                    let insert = self.block_comment_replace(from, to, open, close);
                    let len = insert.len();
                    Some(SiteEdit {
                        from,
                        to,
                        insert,
                        anchor: len,
                        caret: len,
                        primary: i == 0,
                    })
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let (from, to) = if self.has_selection() {
            let range = self.selection();
            (range.start, range.end)
        } else {
            let (line, _) = self.line_col(self.caret);
            (self.offset(line, 0), self.line_end(line))
        };
        if from >= to {
            return;
        }
        let replacement = self.block_comment_replace(from, to, open, close);
        self.edit_range(from, to, &replacement, OP_OTHER, None);
    }

    /// 在光标处插入一级缩进（空格）；没有选区时使用，有选区时由调用方整块缩进。
    pub(crate) fn indent_at_caret(&mut self, tab_width: usize) {
        let pad = " ".repeat(tab_width.max(1));
        if self.has_multi() {
            self.replace_all(&pad, OP_OTHER);
        } else if self.has_selection() {
            self.replace(&pad);
        } else {
            self.edit_range(self.caret, self.caret, &pad, OP_OTHER, None);
        }
    }

    /// 从 `at` 处换行后要插入的文字：换行加当前行缩进；`smart` 为真时在 `:` 之后多缩进一级。
    fn newline_insert(&self, at: usize, indent: usize, smart: bool) -> String {
        let (line, col) = self.line_col(at);
        let start = self.offset(line, 0);
        let end = self.line_end(line);
        let at = at.clamp(start, end);
        let leading: String = self.text[start..at]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let mut pad = leading.clone();
        if smart && col > leading.chars().count() {
            let before = self.text[start..at].trim_end();
            if before.ends_with(':') {
                pad.push_str(&" ".repeat(indent.max(1)));
            }
        }
        // Giữ kiểu xuống dòng của dòng hiện tại; với dòng cuối không có
        // newline thì dùng kiểu xuất hiện đầu tiên trong cell.
        let ending = if self.text[end..].starts_with("\r\n") {
            "\r\n"
        } else if self.text[end..].starts_with('\n') {
            "\n"
        } else {
            self.text.find('\n').map_or("\n", |i| {
                if i > 0 && self.text.as_bytes()[i - 1] == b'\r' {
                    "\r\n"
                } else {
                    "\n"
                }
            })
        };
        format!("{ending}{pad}")
    }

    /// 在光标处换行，保持当前行的缩进；`smart` 为真时在 `:` 之后多缩进一级。
    pub(crate) fn newline(&mut self, indent: usize, smart: bool) {
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let insert = self.newline_insert(s.start(), indent, smart);
                    let len = insert.len();
                    SiteEdit {
                        from: s.start(),
                        to: s.end(),
                        insert,
                        anchor: len,
                        caret: len,
                        primary: i == 0,
                    }
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let range = self.selection();
        let insert = self.newline_insert(range.start, indent, smart);
        self.edit_range(range.start, range.end, &insert, OP_OTHER, None);
    }

    /// 粘贴文本：多行文本按当前缩进补齐后续行的缩进；`whole_line` 为真且没有选区时
    /// 插到当前行的上方（与编辑区粘贴整行一致）。
    pub(crate) fn paste_text(&mut self, text: &str, whole_line: bool) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.has_multi() {
            let edits: Vec<SiteEdit> = self
                .selections()
                .into_iter()
                .enumerate()
                .map(|(i, s)| {
                    let (from, to, insert) = if whole_line && s.is_empty() {
                        let (line, _) = self.line_col(s.caret);
                        let start = self.offset(line, 0);
                        let mut insert = text.clone();
                        if !insert.ends_with('\n') {
                            insert.push('\n');
                        }
                        (start, start, insert)
                    } else {
                        (s.start(), s.end(), text.clone())
                    };
                    let len = insert.len();
                    SiteEdit {
                        from,
                        to,
                        insert,
                        anchor: len,
                        caret: len,
                        primary: i == 0,
                    }
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        if whole_line && !self.has_selection() {
            let (line, _) = self.line_col(self.caret);
            let start = self.offset(line, 0);
            let mut insert = text;
            if !insert.ends_with('\n') {
                insert.push('\n');
            }
            let len = insert.len();
            self.edit_range(
                start,
                start,
                &insert,
                OP_OTHER,
                Some((start + len, start + len)),
            );
            return;
        }
        if !text.contains('\n') || self.has_selection() && !text.contains('\n') {
            self.replace(&text);
            return;
        }
        let range = self.selection();
        let (line, _) = self.line_col(range.start);
        let line_start = self.offset(line, 0);
        let leading: String = self.text[line_start..range.start]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let parts: Vec<&str> = text.split('\n').collect();
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.push('\n');
                if !part.is_empty() {
                    out.push_str(&leading);
                }
            }
            out.push_str(part);
        }
        self.edit_range(range.start, range.end, &out, OP_OTHER, None);
    }

    /// 缩进选中的各行（或光标所在行）`indent` 个空格；`out` 为真时去掉一层。
    ///
    /// 返回改动后的光标与锚点（选区覆盖整行时留在原处）。
    pub(crate) fn indent_lines(&mut self, indent: usize, out: bool) {
        if self.has_multi() {
            let ranges: Vec<(usize, usize, bool)> = self
                .selections()
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let (first, _) = self.line_col(s.start());
                    let (last, _) = self.line_col(s.end());
                    (first, last, i == 0)
                })
                .collect();
            let edits: Vec<SiteEdit> = self
                .merged_line_ranges(&ranges)
                .into_iter()
                .map(|(first, last, primary)| {
                    let from = self.offset(first, 0);
                    let to = self.line_end(last);
                    let changed = self.indent_block(from, to, indent, out);
                    let caret = changed.len();
                    SiteEdit {
                        from,
                        to,
                        insert: changed,
                        anchor: 0,
                        caret,
                        primary,
                    }
                })
                .collect();
            self.apply_sites(OP_OTHER, edits);
            return;
        }
        let range = self.selection();
        let (first, _) = self.line_col(range.start);
        let (last, _) = self.line_col(range.end);
        let from = self.offset(first, 0);
        let to = self.line_end(last);
        let changed = self.indent_block(from, to, indent, out);
        let caret = (from + changed.len()).min(self.text.len() + changed.len());
        self.edit_range(from, to, &changed, OP_OTHER, Some((caret, from)));
    }

    /// 给 `from..to` 覆盖的各行加或去一级缩进，返回改后的文字。
    fn indent_block(&self, from: usize, to: usize, indent: usize, out: bool) -> String {
        let block = &self.text[from..to];
        let pad = " ".repeat(indent.max(1));
        let mut changed = String::with_capacity(block.len() + pad.len());
        for (i, line) in block.split('\n').enumerate() {
            if i > 0 {
                changed.push('\n');
            }
            if out {
                let trimmed = line
                    .strip_prefix(&pad)
                    .or_else(|| line.strip_prefix('\t'))
                    .unwrap_or_else(|| line.trim_start_matches(' '));
                changed.push_str(trimmed);
            } else if line.is_empty() {
                changed.push_str(line);
            } else {
                changed.push_str(&pad);
                changed.push_str(line);
            }
        }
        changed
    }
}

/// 把 `at` 夹到字符边界上。
pub(crate) fn boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// 第 `index` 个字符处的字节偏移（超过末尾时返回 `text.len()`）。
fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// 按词移动时的字符类别：空白 0、标点 1、词（字母、数字、`_`）2。
fn word_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(text: &str) -> CellEdit {
        CellEdit::new(0, text.to_owned(), 0)
    }

    fn at_end(text: &str) -> CellEdit {
        let mut e = edit(text);
        e.caret = e.text.len();
        e.anchor = e.caret;
        e
    }

    #[test]
    fn inserts_and_deletes() {
        let mut e = edit("ab\ncd");
        e.caret = 1;
        e.anchor = 1;
        e.replace("X");
        assert_eq!(e.text, "aXb\ncd");
        assert_eq!(e.caret, 2);
        e.backspace();
        assert_eq!(e.text, "ab\ncd");
        e.delete();
        assert_eq!(e.text, "a\ncd");
    }

    #[test]
    fn moves_by_line_and_column() {
        let mut e = edit("abc\ndefgh\nij");
        e.move_to(e.offset(0, 2), false);
        e.down(false);
        assert_eq!(e.line_col(e.caret), (1, 2));
        e.down(false);
        assert_eq!(e.line_col(e.caret), (2, 2));
        e.up(false);
        assert_eq!(e.line_col(e.caret), (1, 2));
        assert_eq!(e.line_len(1), 5);
    }

    #[test]
    fn newline_keeps_indent_and_opens_blocks() {
        let mut e = edit("    if x:");
        e.move_to(e.text.len(), false);
        e.newline(4, true);
        assert_eq!(e.text, "    if x:\n        ");
        assert_eq!(e.caret, e.text.len());
    }

    #[test]
    fn crlf_lines_keep_columns_and_newline_style() {
        let mut e = edit("a = 1\r\nb = 2\r\n");
        let first_end = e.line_end(0);
        assert_eq!(first_end, 5);
        assert_eq!(e.line_col(first_end), (0, 5));
        assert_eq!(e.offset(0, 99), first_end);
        assert_eq!(&e.text[first_end..first_end + 2], "\r\n");

        e.move_to(first_end, false);
        e.newline(4, false);
        assert_eq!(e.text, "a = 1\r\n\r\nb = 2\r\n");
        assert_eq!(e.line_col(e.caret), (1, 0));
        assert_eq!(e.offset(1, 0), first_end + 2);

        let second_start = e.offset(2, 0);
        assert_eq!(&e.text[second_start..second_start + 5], "b = 2");
        assert_eq!(e.line_col(second_start + 5), (2, 5));
        assert_eq!(e.line_end(2), second_start + 5);
    }

    #[test]
    fn indents_selected_lines() {
        let mut e = edit("a\nb");
        e.select_all();
        e.indent_lines(2, false);
        assert_eq!(e.text, "  a\n  b");
        e.indent_lines(2, true);
        assert_eq!(e.text, "a\nb");
    }

    #[test]
    fn words_and_selection() {
        let mut e = edit("one two three");
        e.move_to(0, false);
        e.word_right(false);
        assert_eq!(e.caret, 3);
        e.word_right(false);
        assert_eq!(e.caret, 7);
        e.word_left(false);
        assert_eq!(e.caret, 4);
        e.word_left(false);
        assert_eq!(e.caret, 0);
        e.select_all();
        assert_eq!(e.selected_text(), "one two three");
        e.replace("x");
        assert_eq!(e.text, "x");
        assert!(!e.has_selection());
    }

    #[test]
    fn word_moves_stop_at_dots_and_name_parts() {
        let text = "from sklearn.feature_extraction.text import TfidfVectorizer";
        let mut e = edit(text);
        let after_sklearn = text.find('.').unwrap();
        e.move_to(after_sklearn, false);
        e.word_right(false);
        assert_eq!(&text[..e.caret], "from sklearn.");
        e.word_right(false);
        assert_eq!(&text[..e.caret], "from sklearn.feature_extraction");
        e.word_right(false);
        assert_eq!(&text[..e.caret], "from sklearn.feature_extraction.");
        e.move_to(0, false);
        e.word_right(false);
        assert_eq!(&text[..e.caret], "from");
    }

    #[test]
    fn double_and_triple_click_select() {
        let text = "import json\nimport os";
        let mut e = edit(text);
        e.select_word_at(3);
        assert_eq!(e.selected_text(), "import");
        e.select_word_at(text.find("json").unwrap() + 2);
        assert_eq!(e.selected_text(), "json");
        e.select_line_at(text.find("os").unwrap());
        assert_eq!(e.selected_text(), "import os");
        e.select_line_at(0);
        assert_eq!(e.selected_text(), "import json");
    }

    #[test]
    fn undo_and_redo_inside_cell() {
        let mut e = edit("abc");
        e.move_to(3, false);
        e.replace("d");
        assert_eq!(e.text, "abcd");
        assert!(e.undo());
        assert_eq!(e.text, "abc");
        assert!(e.redo());
        assert_eq!(e.text, "abcd");
        assert!(!e.redo());
    }

    #[test]
    fn multibyte_is_safe() {
        let mut e = edit("chào bạn");
        e.move_to(e.text.len(), false);
        e.left(false);
        assert_eq!(e.caret, "chào bạ".len());
        e.backspace();
        assert_eq!(e.text, "chào bn");
    }

    #[test]
    fn word_delete_left_and_right() {
        let mut e = at_end("sklearn.feature import os");
        e.backspace_with(true);
        assert_eq!(e.text, "sklearn.feature import ");
        e.backspace_with(true);
        assert_eq!(e.text, "sklearn.feature ");
        e.backspace_with(true);
        assert_eq!(e.text, "sklearn.");
        e.backspace_with(true);
        assert_eq!(e.text, "sklearn");
        let mut e = edit("one two three");
        e.move_to(0, false);
        e.delete_with(true);
        assert_eq!(e.text, " two three");
        e.delete_with(true);
        assert_eq!(e.text, " two three".replace(" two", ""));
    }

    #[test]
    fn word_delete_merges_multibyte() {
        let mut e = at_end("chào bạn");
        e.backspace_with(true);
        assert_eq!(e.text, "chào ");
        e.backspace_with(true);
        assert_eq!(e.text, "");
    }

    #[test]
    fn typing_is_grouped_into_one_undo() {
        let mut e = edit("");
        for c in "hello".chars() {
            e.insert_auto(&c.to_string(), AutoPairs::default());
        }
        assert_eq!(e.text, "hello");
        assert!(e.undo());
        assert_eq!(e.text, "");
        assert!(e.redo());
        assert_eq!(e.text, "hello");
        // 移动光标后不再与前面的输入合并。
        let mut e = at_end("ab");
        e.insert_auto("c", AutoPairs::default());
        e.left(false);
        e.insert_auto("d", AutoPairs::default());
        assert_eq!(e.text, "abdc");
        assert!(e.undo());
        assert_eq!(e.text, "abc");
    }

    #[test]
    fn backspace_typing_groups() {
        let mut e = at_end("abc");
        e.backspace();
        e.backspace();
        assert_eq!(e.text, "a");
        assert!(e.undo());
        assert_eq!(e.text, "abc");
    }

    #[test]
    fn home_smart_and_doc_navigation() {
        let mut e = edit("  abc\n  def");
        e.move_to(e.text.len(), false);
        e.doc_start(false);
        assert_eq!(e.caret, 0);
        e.home(false);
        assert_eq!(e.caret, 2);
        e.home(false);
        assert_eq!(e.caret, 0);
        e.move_to(e.text.len(), false);
        e.home(false);
        assert_eq!(e.caret, e.text.find("def").unwrap());
        e.doc_end(false);
        assert_eq!(e.caret, e.text.len());
        e.page(1, false, false);
        assert_eq!(e.line_col(e.caret).0, 0);
        e.page(1, true, false);
        assert_eq!(e.line_col(e.caret).0, 1);
    }

    #[test]
    fn select_line_extends() {
        let mut e = edit("a\nb\nc");
        e.move_to(0, false);
        e.select_line();
        assert_eq!(e.selected_text(), "a\n");
        e.select_line();
        assert_eq!(e.selected_text(), "a\nb\n");
        e.select_line();
        assert_eq!(e.selected_text(), "a\nb\nc");
    }

    #[test]
    fn line_operations() {
        let mut e = edit("a\nb\nc");
        e.move_to(0, false);
        e.copy_lines(true);
        assert_eq!(e.text, "a\na\nb\nc");
        let mut e = edit("a\nb\nc");
        e.move_to(0, false);
        e.copy_lines(false);
        assert_eq!(e.text, "a\na\nb\nc");
        let mut e = edit("a\nb\nc");
        e.move_to(0, false);
        e.move_lines(true);
        assert_eq!(e.text, "b\na\nc");
        let mut e = edit("a\nb\nc");
        e.move_to(e.text.len(), false);
        e.move_lines(false);
        assert_eq!(e.text, "a\nc\nb");
        let mut e = edit("a\nb\nc");
        e.move_to(0, false);
        e.delete_line();
        assert_eq!(e.text, "b\nc");
        let mut e = edit("a\nb\nc");
        e.move_to(e.text.len(), false);
        e.delete_line();
        assert_eq!(e.text, "a\nb");
        let mut e = at_end("a\nb");
        e.open_line(true);
        assert_eq!(e.text, "a\nb\n");
        assert_eq!(e.caret, e.text.len());
        let mut e = edit("a\nb");
        e.move_to(0, false);
        e.open_line(false);
        assert_eq!(e.text, "\na\nb");
        assert_eq!(e.caret, 0);
        let mut e = edit("a\n  b\nc");
        e.move_to(0, false);
        e.join_lines();
        assert_eq!(e.text, "ab\nc");
    }

    #[test]
    fn comments_toggle() {
        let mut e = edit("x = 1\ny = 2");
        e.select_all();
        e.toggle_line_comment("#");
        assert_eq!(e.text, "# x = 1\n# y = 2");
        e.toggle_line_comment("#");
        assert_eq!(e.text, "x = 1\ny = 2");
        let mut e = edit("    x = 1");
        e.move_to(e.text.len(), false);
        e.toggle_line_comment("#");
        assert_eq!(e.text, "    # x = 1");
        let mut e = edit("hello");
        e.move_to(0, false);
        e.toggle_block_comment("<!--", "-->");
        assert_eq!(e.text, "<!-- hello -->");
        e.toggle_block_comment("<!--", "-->");
        assert_eq!(e.text, "hello");
    }

    #[test]
    fn auto_pairs() {
        let mut e = edit("");
        assert!(e.insert_auto("(", AutoPairs::default()));
        assert_eq!(e.text, "()");
        assert_eq!(e.caret, 1);
        assert!(e.insert_auto(")", AutoPairs::default()));
        assert_eq!(e.text, "()");
        assert_eq!(e.caret, 2);
        let mut e = edit("");
        assert!(e.insert_auto("\"", AutoPairs::default()));
        assert_eq!(e.text, "\"\"");
        let mut e = edit("x");
        e.select_all();
        assert!(e.insert_auto("(", AutoPairs::default()));
        assert_eq!(e.text, "(x)");
        let mut e = edit("a");
        e.move_to(1, false);
        assert!(!e.insert_auto("\"", AutoPairs::default()));
        assert_eq!(e.text, "a\"");
        let mut pairs = AutoPairs::default();
        pairs.set(AutoPair::Brackets, Some(false));
        let mut e = edit("");
        assert!(!e.insert_auto("(", pairs));
        assert_eq!(e.text, "(");
    }

    #[test]
    fn copy_text_takes_line_or_selection() {
        let mut e = edit("ab\ncd");
        e.move_to(1, false);
        assert_eq!(e.copy_text(), ("ab\n".to_owned(), true));
        assert_eq!(e.copy_text().0, "ab\n");
        let mut e = at_end("ab\ncd");
        assert_eq!(e.copy_text(), ("cd\n".to_owned(), true));
        e.move_to(1, false);
        e.move_to(4, true);
        let (text, whole) = e.copy_text();
        assert_eq!((text.as_str(), whole), ("b\nc", false));
    }

    #[test]
    fn revision_tracks_text_changes_only() {
        let mut e = edit("abc");
        let before = e.revision();
        e.move_to(2, false);
        e.select_all();
        assert_eq!(e.revision(), before);
        e.move_to(1, false);
        e.insert_auto("x", AutoPairs::default());
        assert_ne!(e.revision(), before);
        let typed = e.revision();
        e.undo();
        assert_ne!(e.revision(), typed);
        e.left(false);
        assert_eq!(e.text, "abc");
    }

    #[test]
    fn paste_smart_and_whole_line() {
        let mut e = edit("    ");
        e.move_to(4, false);
        e.paste_text("a\nb", false);
        assert_eq!(e.text, "    a\n    b");
        let mut e = edit("x\ny");
        e.move_to(e.text.len(), false);
        e.paste_text("line\n", true);
        assert_eq!(e.text, "x\nline\ny");
    }

    #[test]
    fn old_undo_and_redo_still_work() {
        let mut e = edit("abc");
        e.move_to(3, false);
        e.insert_typed("de");
        assert_eq!(e.text, "abcde");
        assert!(e.undo());
        assert_eq!(e.text, "abc");
        assert!(!e.undo());
        assert!(e.redo());
        assert_eq!(e.text, "abcde");
    }

    #[test]
    fn multi_cursor_typing_undo_redo() {
        let mut e = edit("foo bar foo baz foo");
        e.move_to(0, false);
        assert!(e.add_next_occurrence(false));
        assert_eq!(e.selections().len(), 1);
        assert_eq!(e.selected_text(), "foo");
        assert!(e.add_next_occurrence(false));
        assert_eq!(e.selections().len(), 2);
        e.insert_typed("X");
        assert_eq!(e.text, "X bar X baz foo");
        assert_eq!(e.selections().len(), 2);
        e.insert_typed("Y");
        assert_eq!(e.text, "XY bar XY baz foo");
        assert_eq!(e.selections().len(), 2);
        assert!(e.undo());
        assert_eq!(e.text, "X bar X baz foo");
        assert_eq!(e.selections().len(), 2);
        assert!(e.undo());
        assert_eq!(e.text, "foo bar foo baz foo");
        assert!(e.redo());
        assert_eq!(e.text, "X bar X baz foo");
        assert!(e.redo());
        assert_eq!(e.text, "XY bar XY baz foo");
    }

    #[test]
    fn multi_cursor_backspace_delete_and_cursor_undo() {
        let mut e = edit("abcd");
        e.add_cursor(2, 2);
        assert!(e.add_cursor(4, 4));
        assert!(e.add_cursor(1, 1));
        assert_eq!(e.selections().len(), 4);
        e.backspace_with(false);
        assert_eq!(e.text, "c");
        assert!(e.undo());
        assert_eq!(e.text, "abcd");
        assert_eq!(e.selections().len(), 4);
        // 两个光标在词尾，按词退格各删一个词。
        let mut e = edit("one two");
        e.move_to(3, false);
        assert!(e.add_cursor(7, 7));
        e.backspace_with(true);
        assert_eq!(e.text, " ");
        assert!(e.undo());
        assert_eq!(e.text, "one two");
        assert_eq!(e.selections().len(), 2);
        // 光标撤销回到添加光标之前。
        assert!(e.cursor_undo());
        assert_eq!(e.selections().len(), 1);
        assert!(!e.cursor_undo());
    }

    #[test]
    fn multi_cursor_lines_comment_and_indent() {
        let mut e = edit("a\nb\nc\nd");
        e.move_to(0, false);
        assert!(e.add_cursor(4, 4));
        e.toggle_line_comment("#");
        assert_eq!(e.text, "# a\nb\n# c\nd");
        e.toggle_line_comment("#");
        assert_eq!(e.text, "a\nb\nc\nd");
        e.indent_lines(2, false);
        assert_eq!(e.text, "  a\nb\n  c\nd");
        e.indent_lines(2, true);
        assert_eq!(e.text, "a\nb\nc\nd");
        e.delete_line();
        assert_eq!(e.text, "b\nd");
        assert!(e.undo());
        assert_eq!(e.text, "a\nb\nc\nd");
        e.newline(4, false);
        assert_eq!(e.text, "\n\nb\n\n\nd");
        assert!(e.undo());
        assert_eq!(e.text, "a\nb\nc\nd");
    }

    #[test]
    fn multi_cursor_vertical_and_esc_collapse() {
        let mut e = edit("abcd\nabce\nabcf");
        e.move_to(2, false);
        assert!(e.add_cursor_vertical(false));
        assert_eq!(e.selections().len(), 2);
        assert!(e.add_cursor_vertical(false));
        assert_eq!(e.selections().len(), 3);
        assert!(!e.add_cursor_vertical(false));
        e.insert_typed("X");
        assert_eq!(e.text, "abXcd\nabXce\nabXcf");
        assert_eq!(e.selections().len(), 3);
        e.left(false);
        assert_eq!(e.selections().len(), 3);
        assert!(e.clear_extra_cursors());
        assert_eq!(e.selections().len(), 1);
        assert!(e.cursor_undo());
        assert_eq!(e.selections().len(), 3);
    }

    #[test]
    fn multi_cursor_occurrences_and_line_ends() {
        let mut e = edit("x1 x2 x1 x1");
        e.move_to(0, false);
        assert!(e.select_all_occurrences());
        assert_eq!(e.selections().len(), 3);
        e.insert_typed("y");
        assert_eq!(e.text, "y x2 y y");
        assert_eq!(e.selections().len(), 3);
        // 跳过下一个出现。
        let mut e = edit("a a a a");
        e.select_word_at(0);
        assert!(e.add_next_occurrence(true));
        assert_eq!(e.selections().len(), 2);
        assert_eq!(e.extra_selections()[0].start(), 4);
        let (copied, whole) = e.copy_text();
        assert_eq!(copied, "a\na");
        assert!(!whole);
        e.cut();
        assert_eq!(e.text, " a  a");
        // 行尾光标。
        let mut e = edit("ab\nabcd");
        e.move_to(0, false);
        e.select_line();
        e.select_line();
        e.add_cursors_to_line_ends();
        assert_eq!(e.extra_selections().len(), 1);
        e.insert_typed("!");
        assert_eq!(e.text, "ab!\nabcd!");
    }

    #[test]
    fn multi_cursor_cap_and_cleanup() {
        let mut e = edit(&"a ".repeat(400));
        e.move_to(0, false);
        e.select_word_at(0);
        assert!(e.select_all_occurrences());
        assert!(e.selections().len() <= MAX_CURSORS);
        // 重叠或相同的光标不会被加入。
        let mut e = edit("abcdef");
        assert!(e.add_cursor(1, 1));
        assert!(!e.add_cursor(1, 1));
        assert!(e.add_cursor(3, 5));
        assert!(!e.add_cursor(4, 4));
    }

    #[test]
    fn change_case_selection_caret_and_multi() {
        let mut e = edit("hello world");
        e.select_range(6, 11);
        e.change_case(Case::Upper);
        assert_eq!(e.text, "hello WORLD");
        assert_eq!(e.selection(), 6..11);
        assert!(e.undo());
        assert_eq!(e.text, "hello world");
        // 反方向选区转换后保持方向。
        e.move_to(0, false);
        e.anchor = 5;
        e.caret = 0;
        e.change_case(Case::Lower);
        assert_eq!(e.text, "hello world");
        e.anchor = 5;
        e.caret = 0;
        e.text = "HELLO world".to_owned();
        e.change_case(Case::Lower);
        assert_eq!(e.text, "hello world");
        assert_eq!((e.anchor, e.caret), (5, 0));
        // 无选区时转换光标处的词，光标保持相对位置。
        let mut e = edit("hello world");
        e.move_to(7, false);
        e.change_case(Case::Title);
        assert_eq!(e.text, "hello World");
        assert_eq!(e.caret, 7);
        assert!(!e.has_selection());
        e.move_to(0, false);
        e.change_case(Case::Toggle);
        assert_eq!(e.text, "HELLO World");
        e.move_to(0, false);
        e.change_case(Case::Toggle);
        assert_eq!(e.text, "hello World");
        // 多光标。
        let mut e = edit("foo bar foo");
        e.select_range(0, 3);
        assert!(e.select_all_occurrences());
        e.change_case(Case::Upper);
        assert_eq!(e.text, "FOO bar FOO");
        assert_eq!(e.selections().len(), 2);
        assert!(e.undo());
        assert_eq!(e.text, "foo bar foo");
        assert_eq!(e.selections().len(), 2);
        // 没有改动时不产生撤销记录。
        let mut e = edit("abc");
        e.select_range(0, 3);
        e.change_case(Case::Upper);
        e.change_case(Case::Upper);
        assert!(e.undo());
        assert_eq!(e.text, "abc");
        assert!(!e.undo());
        // 大小写转换改变字节长度时，光标仍落在字符边界上。
        let mut e = edit("İx");
        e.move_to("İ".len(), false);
        e.change_case(Case::Lower);
        assert!(e.caret <= e.text.len());
        assert!(e.text.is_char_boundary(e.caret));
        assert!(e.text.is_char_boundary(e.anchor));
    }

    #[test]
    fn change_case_keeps_caret_after_complete_grapheme() {
        let mut e = edit("İ");
        e.move_to(e.text.len(), false);
        e.change_case(Case::Lower);
        assert_eq!(e.text, "i\u{307}");
        assert_eq!(e.caret, e.text.len());
        e.insert_typed("!");
        assert_eq!(e.text, "i\u{307}!");

        let mut e = edit("ß");
        e.move_to(e.text.len(), false);
        e.change_case(Case::Upper);
        assert_eq!(e.text, "SS");
        assert_eq!(e.caret, 2);
        e.insert_typed("!");
        assert_eq!(e.text, "SS!");
    }

    #[test]
    fn expand_and_shrink_selection() {
        let mut e = edit("a = foo(bar, baz)\nnext");
        let bar = e.text.find("bar").unwrap();
        e.move_to(bar + 1, false);
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "bar");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "bar, baz");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "(bar, baz)");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "a = foo(bar, baz)");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "a = foo(bar, baz)\n");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), e.text);
        assert!(!e.expand_selection());
        assert!(e.shrink_selection());
        assert_eq!(e.selected_text(), "a = foo(bar, baz)\n");
        for _ in 0..4 {
            assert!(e.shrink_selection());
        }
        assert_eq!(e.selected_text(), "bar");
        assert!(e.shrink_selection());
        assert!(!e.has_selection());
        assert!(!e.shrink_selection());
        // 没有扩大记录时，缩小会收起选区。
        let mut e = edit("abcdef");
        e.select_range(1, 4);
        assert!(e.shrink_selection());
        assert!(!e.has_selection());
        assert_eq!(e.caret, 1);
        assert!(!e.shrink_selection());
        // 字符串。
        let mut e = edit("x = \"hello world\"");
        e.move_to(7, false);
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "hello");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "hello world");
        assert!(e.expand_selection());
        assert_eq!(e.selected_text(), "\"hello world\"");
        // 多光标各自扩大/缩小。
        let mut e = edit("foo(bar) baz(qux)");
        e.move_to(5, false);
        let qux = e.text.find("qux").unwrap();
        assert!(e.add_cursor(qux, qux));
        assert!(e.expand_selection());
        assert_eq!(e.selections().len(), 2);
        assert_eq!(e.selected_text(), "bar");
        assert!(e.shrink_selection());
        assert_eq!(e.selections().len(), 2);
        assert!(!e.has_selection());
    }

    #[test]
    fn transpose_chars_positions_and_undo() {
        let mut e = edit("ab");
        e.move_to(1, false);
        assert!(e.transpose_chars());
        assert_eq!(e.text, "ba");
        assert_eq!(e.caret, 2);
        assert!(e.undo());
        assert_eq!(e.text, "ab");
        assert_eq!(e.caret, 1);
        // 行尾交换前两个字符。
        let mut e = edit("abc\ndef");
        e.move_to(3, false);
        assert!(e.transpose_chars());
        assert_eq!(e.text, "acb\ndef");
        assert_eq!(e.caret, 3);
        // 行首无法交换。
        let mut e = edit("ab");
        e.move_to(0, false);
        assert!(!e.transpose_chars());
        assert_eq!(e.text, "ab");
        // 多字节字符。
        let mut e = edit("aéb");
        e.move_to(3, false);
        assert!(e.transpose_chars());
        assert_eq!(e.text, "abé");
        assert_eq!(e.caret, 4);
        // 两个相同字符只移动光标。
        let mut e = edit("aa");
        e.move_to(1, false);
        assert!(!e.transpose_chars());
        assert_eq!(e.text, "aa");
        assert_eq!(e.caret, 2);
        // 有选区时不处理。
        let mut e = edit("abc");
        e.select_range(0, 2);
        assert!(!e.transpose_chars());
        assert_eq!(e.text, "abc");
    }

    #[test]
    fn sort_remove_and_trim_lines_with_undo() {
        // 整格排序：忽略大小写，倒序为反转；一步撤销恢复原文和选区。
        let mut e = edit("b\nA\na\nB");
        assert!(e.sort_lines(false));
        assert_eq!(e.text, "a\nA\nb\nB");
        // 已排好序时不记录改动。
        assert!(!e.sort_lines(false));
        assert!(e.undo());
        assert_eq!(e.text, "b\nA\na\nB");
        assert!(e.sort_lines(true));
        assert_eq!(e.text, "B\nb\nA\na");
        // 选区只覆盖两行时只排这两行。
        let mut e = edit("c\nb\na");
        e.select_range(0, 3);
        assert!(e.sort_lines(false));
        assert_eq!(e.text, "b\nc\na");

        // 删除重复行（保留第一次出现）与删除空行（只含空白也算）。
        let mut e = edit("a\nb\na\nc\nb");
        assert!(e.remove_duplicate_lines());
        assert_eq!(e.text, "a\nb\nc");
        assert!(!e.remove_duplicate_lines());
        let mut e = edit("a\nb\na\n");
        assert!(e.remove_duplicate_lines());
        assert_eq!(e.text, "a\nb\n");
        let mut e = edit("a\n\n \nb\n");
        assert!(e.remove_blank_lines());
        assert_eq!(e.text, "a\nb\n");
        assert!(e.undo());
        assert_eq!(e.text, "a\n\n \nb\n");

        // 删除行尾空格与制表符，不动行首缩进和全角空格，撤销恢复。
        let mut e = edit("a  \nb\t\n  c\n\u{3000} ");
        assert!(e.trim_trailing_whitespace());
        assert_eq!(e.text, "a\nb\n  c\n\u{3000}");
        assert!(e.undo());
        assert_eq!(e.text, "a  \nb\t\n  c\n\u{3000} ");
    }

    #[test]
    fn jump_to_matching_bracket() {
        let mut e = edit("fn(a[b])");
        e.move_to(2, false);
        assert!(e.jump_to_bracket());
        assert_eq!(e.caret, 7);
        // 光标在右括号之前时先看左侧的 `]`；越过右括号后跳回 `(`。
        assert!(e.jump_to_bracket());
        assert_eq!(e.caret, 4);
        e.move_to(8, false);
        assert!(e.jump_to_bracket());
        assert_eq!(e.caret, 2);
        // 不在括号旁：跳到包住光标的左括号；外面没有时跳到之后第一个括号。
        let mut e = edit("x (a b) y");
        e.move_to(4, false);
        assert!(e.jump_to_bracket());
        assert_eq!(e.caret, 2);
        e.move_to(9, false);
        assert!(!e.jump_to_bracket());
        // 没有括号时不动。
        let mut e = edit("abc");
        e.move_to(1, false);
        assert!(!e.jump_to_bracket());
        assert_eq!(e.caret, 1);
    }

    #[test]
    fn column_select_builds_rectangular_selections() {
        let mut e = edit("abcd\nab\nefgh");
        e.move_to(1, false);
        assert!(e.column_select(ColumnStep::Down));
        assert_eq!(e.selections().len(), 2);
        assert!(e.column_select(ColumnStep::Right));
        assert!(e.column_select(ColumnStep::Down));
        let sels = e.selections();
        assert_eq!(sels.len(), 3);
        // 光标端所在行（第三行）是主选区，其余按行号排列。
        assert_eq!(sels[0].start(), 9);
        assert_eq!(sels[0].end(), 10);
        assert_eq!(sels[1].start(), 1);
        assert_eq!(sels[1].end(), 2);
        assert_eq!(sels[2].start(), 6);
        assert_eq!(sels[2].end(), 7);
        e.insert_typed("X");
        assert_eq!(e.text, "aXcd\naX\neXgh");
        // 撤销一步恢复全部三处。
        assert!(e.undo());
        assert_eq!(e.text, "abcd\nab\nefgh");
        assert_eq!(e.selections().len(), 3);
        // 选区变化后重新从光标所在行列开始。
        e.move_to(0, false);
        assert!(e.column_select(ColumnStep::Down));
        let sels = e.selections();
        assert_eq!(sels.len(), 2);
        assert_eq!(sels[0], Selection::caret(5));
        assert_eq!(sels[1], Selection::caret(0));
    }
}
