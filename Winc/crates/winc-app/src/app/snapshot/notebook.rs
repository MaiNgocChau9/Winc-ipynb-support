//! 笔记本预览的查找与替换测试：在单元格源码里查找、跳转、替换一格与全部替换一步撤销。

use winc_editor::{Command, PreviewKind};

use super::*;

/// 三个单元格、共 6 处 `alpha` 的最小笔记本。
fn notebook_json() -> &'static str {
    r##"{
 "cells": [
  {"cell_type": "markdown", "metadata": {}, "source": ["# Title alpha\n", "second alpha line"]},
  {"cell_type": "code", "execution_count": null, "metadata": {}, "outputs": [], "source": ["import alpha\n", "print(alpha)"]},
  {"cell_type": "code", "execution_count": null, "metadata": {}, "outputs": [], "source": ["alpha = alpha + 1"]}
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}"##
}

/// 打开查找并设置查询与选项，重新搜索。
fn set_query(app: &mut App, query: &str) {
    app.bars.find.input.set_text(query);
    app.bars.search.query = query.to_owned();
    app.search_changed();
}

/// 当前笔记本各单元格的源码。
fn sources(app: &App) -> Vec<String> {
    app.editor
        .active()
        .unwrap()
        .notebook
        .as_ref()
        .unwrap()
        .notebook()
        .unwrap()
        .cells
        .iter()
        .map(|cell| cell.source.clone())
        .collect()
}

/// 当前编辑格选中的字节范围与格号。
fn edit_selection(app: &App) -> Option<(usize, usize, usize)> {
    app.preview
        .notebook
        .edit
        .as_ref()
        .map(|edit| (edit.cell, edit.selection().start, edit.selection().end))
}

#[test]
fn notebook_find_searches_cells_and_replaces_in_one_undo() {
    let dir = search_folder("notebook-find");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    assert_eq!(
        app.editor.active().unwrap().preview_kind(),
        Some(PreviewKind::Notebook)
    );

    // 笔记本标签里打开查找：作用于单元格源码，可以替换。
    app.open_search(false);
    assert!(app.bars.find.open && app.notebook_find_active());
    assert!(app.can_replace());

    // 第一次搜索从文档开头找，进入第一格并选中命中。
    set_query(&mut app, "alpha");
    assert_eq!(app.preview.notebook.find.total(), 6);
    let first = app.preview.notebook.find.current_match().unwrap();
    assert_eq!((first.cell, first.start, first.end), (0, 8, 13));
    assert_eq!(edit_selection(&app), Some((0, 8, 13)));

    // 下一处、上一处在单元格之间移动并绕回。
    app.find_next(false);
    let second = app.preview.notebook.find.current_match().unwrap();
    assert_eq!((second.cell, second.start, second.end), (0, 21, 26));
    assert_eq!(edit_selection(&app), Some((0, 21, 26)));
    app.find_next(false);
    assert_eq!(edit_selection(&app), Some((1, 7, 12)));
    app.find_next(true);
    assert_eq!(edit_selection(&app), Some((0, 21, 26)));

    // 选项：区分大小写时找不到大写查询，取消后恢复；正则也能匹配。
    app.bars.search.case_sensitive = true;
    set_query(&mut app, "ALPHA");
    assert_eq!(app.preview.notebook.find.total(), 0);
    app.bars.search.case_sensitive = false;
    set_query(&mut app, "ALPHA");
    assert_eq!(app.preview.notebook.find.total(), 6);
    app.bars.search.regex = true;
    set_query(&mut app, "al[a-z]+");
    assert_eq!(app.preview.notebook.find.total(), 6);
    app.bars.search.regex = false;

    // 替换当前命中：只改正在编辑的那一格，并跳到下一处。
    set_query(&mut app, "alpha");
    app.bars.find.replace_input.set_text("beta");
    app.bars.search.replacement = "beta".to_owned();
    app.replace_current();
    // 当前命中是第 0 格第二行的 alpha；替换后跳到第 1 格的第一处。
    let edit = app.preview.notebook.edit.as_ref().unwrap();
    assert_eq!(edit.cell, 1);
    assert_eq!(edit_selection(&app), Some((1, 7, 12)));
    assert_eq!(
        sources(&app)[0],
        "# Title alpha\nsecond beta line".to_owned()
    );

    // 全部替换：剩下的 5 处一起改掉，一次写回文档。
    app.bars.find.replace_input.set_text("gamma");
    app.bars.search.replacement = "gamma".to_owned();
    app.replace_all();
    assert!(app.preview.notebook.edit.is_none());
    assert_eq!(
        sources(&app),
        vec![
            "# Title gamma\nsecond beta line".to_owned(),
            "import gamma\nprint(gamma)".to_owned(),
            "gamma = gamma + 1".to_owned(),
        ]
    );
    // 重扫后全部替换的结果继续用于高亮（不留下旧位置）。
    assert_eq!(app.preview.notebook.find.total(), 0);
    assert!(app.preview.notebook.find.current_match().is_none());

    // 撤销一次就回到全部替换之前（只改回 gamma，beta 来自更早的一步）。
    let page = app.page_lines();
    let tab = app.editor.active_tab_width();
    let pairs = app.config.auto_pairs;
    app.editor
        .active_mut()
        .unwrap()
        .execute_with_auto_pairs(Command::Undo, page, tab, pairs);
    let text = app
        .editor
        .active()
        .unwrap()
        .text()
        .rope()
        .unwrap()
        .to_string();
    assert!(!text.contains("gamma") && text.contains("beta"));
    app.wait_for_notebooks();
    assert_eq!(
        sources(&app)[0],
        "# Title alpha\nsecond beta line".to_owned()
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_find_regex_replacement_expands_groups() {
    let dir = search_folder("notebook-find-regex");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.open_search(true);
    assert!(app.bars.find.replace_open);

    app.bars.search.regex = true;
    set_query(&mut app, "(al)pha");
    assert_eq!(app.preview.notebook.find.total(), 6);
    app.bars.find.replace_input.set_text("${1}X");
    app.bars.search.replacement = "${1}X".to_owned();
    app.replace_all();
    assert_eq!(
        sources(&app),
        vec![
            "# Title alX\nsecond alX line".to_owned(),
            "import alX\nprint(alX)".to_owned(),
            "alX = alX + 1".to_owned(),
        ]
    );

    // 关闭查找条后释放匹配结果，焦点回到编辑区。
    app.close_search();
    assert!(!app.notebook_find_active());
    assert_eq!(app.preview.notebook.find.total(), 0);
    paint(&mut app);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_replace_all_respects_part_filter() {
    use crate::app::preview::notebook::find::FindPartFilter;
    use winc_layout::SearchButton;

    let dir = search_folder("notebook-replace-filter");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.open_search(true);
    set_query(&mut app, "alpha");
    app.bars.find.replace_input.set_text("beta");
    app.bars.search.replacement = "beta".to_owned();
    let original = sources(&app);

    // 只看源码：全部替换照常生效。先切换过滤器，再修改查询让结果不被当前命中影响。
    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::Source
    );
    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::RenderedMarkdown
    );
    app.replace_all();
    assert_eq!(sources(&app), original);

    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::Output
    );
    app.replace_all();
    assert_eq!(sources(&app), original);

    app.press_search_button(SearchButton::Filter);
    assert_eq!(app.preview.notebook.find.part_filter(), FindPartFilter::All);
    app.replace_all();
    assert!(
        sources(&app)
            .iter()
            .all(|source| !source.contains("alpha") && source.contains("beta"))
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_edit_scrolls_caret_into_view() {
    use crate::app::preview::notebook::edit::CellEdit;

    let dir = search_folder("notebook-caret-scroll");
    let path = dir.join("demo.ipynb");
    let source: String = (0..120).map(|i| format!("value_{i} = {i}\n")).collect();
    let caret = source.len() / 2;
    let escaped = source.replace('\n', "\\n");
    let json = format!(
        "{{\"cells\": [{{\"cell_type\": \"code\", \"execution_count\": null, \"metadata\": {{}}, \"outputs\": [], \"source\": \"{escaped}\"}}], \"metadata\": {{}}, \"nbformat\": 4, \"nbformat_minor\": 5}}"
    );
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);
    assert_eq!(app.preview.notebook.scroll, 0.0);

    // 光标在长单元格末尾：进入编辑后应滚动到光标处。
    app.preview.notebook.edit = Some(CellEdit::new(0, source.clone(), caret));
    paint(&mut app);
    app.notebook_ensure_caret_visible();
    assert!(app.preview.notebook.scroll > 0.0);
    let scrolled_once = app.preview.notebook.scroll;
    app.notebook_ensure_caret_visible();
    assert_eq!(
        app.preview.notebook.scroll, scrolled_once,
        "lặp ensure không được cuộn thêm với geometry cũ"
    );
    paint(&mut app);
    let content = app.preview.notebook.layout.content;
    let slot = app
        .preview
        .notebook
        .layout
        .cells
        .iter()
        .find(|slot| slot.cell == 0)
        .copied()
        .unwrap();
    let line_h = app.preview.notebook.layout.line_height;
    let (line, _) = app.preview.notebook.edit.as_ref().unwrap().line_col(caret);
    let top = slot.text.1 + line as f32 * line_h;
    let bottom = top + line_h;
    assert!(top >= content.y && bottom <= content.bottom());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_caret_visible_after_multi_line_insert_rebuilds_layout() {
    use crate::app::preview::notebook::edit::CellEdit;

    let dir = search_folder("notebook-caret-after-reflow");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": null, "metadata": {}, "outputs": [], "source": "x = 1"}
 ],
 "metadata": {}, "nbformat": 4, "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.preview.notebook.edit = Some(CellEdit::new(0, "x = 1".to_owned(), 5));
    paint_once(&mut app);
    assert_eq!(app.preview.notebook.layout.max_scroll, 0.0);

    let inserted: String = (0..120).map(|i| format!("\nvalue_{i} = {i}")).collect();
    assert!(app.notebook_insert_text(&inserted));
    // Reflow xong mới có max_scroll đúng; frame tiếp theo phải giữ caret trong vùng nhìn.
    paint_once(&mut app);
    paint_once(&mut app);

    let content = app.preview.notebook.layout.content;
    let slot = app
        .preview
        .notebook
        .layout
        .cells
        .iter()
        .find(|slot| slot.cell == 0)
        .copied()
        .unwrap();
    let line_h = app.preview.notebook.layout.line_height;
    let edit = app.preview.notebook.edit.as_ref().unwrap();
    let (line, _) = edit.line_col(edit.caret);
    let top = slot.text.1 + line as f32 * line_h;
    assert!(
        top >= content.y && top + line_h <= content.bottom(),
        "con trỏ phải nằm trong vùng nhìn sau khi reflow: top={top}, content={content:?}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_full_width_reflows_live_during_width_animation() {
    use crate::app::animation::{Clock, SIDEBAR_ANIMATION};
    use crate::app::workspace::tree::SidebarMotion;

    let dir = search_folder("notebook-width-animation");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.config.notebook_full_width = Some(true);

    let geometry = |app: &App| {
        let cache = app.preview.notebook.cache.as_ref().unwrap();
        (cache.width, cache.gutter, cache.content_left)
    };

    // 先按侧栏展开的状态排好一帧，再开始收起侧栏的宽度动画。
    app.panels.sidebar.visible = true;
    app.panels.sidebar.motion = None;
    paint_once(&mut app);
    let open = geometry(&app);
    assert!(open.0 < 940.0, "测试窗口应比最大宽度窄");

    app.panels.sidebar.visible = false;
    app.panels.sidebar.motion = Some(SidebarMotion {
        from: 1.0,
        clock: Clock::stopped(SIDEBAR_ANIMATION, SIDEBAR_ANIMATION / 2),
    });
    paint_once(&mut app);
    // 动画中途就按当前区域宽度重排，不能等动画结束；卡片仍居中，两侧留白相等。
    let mid = geometry(&app);
    assert!(mid.0 > open.0, "动画中途应已更新宽度");
    let content = app.preview.notebook.layout.content;
    let left_gap = mid.2;
    let right_gap = content.w - mid.2 - mid.0;
    assert!((left_gap - right_gap).abs() <= 1.0, "卡片两侧留白应相等");

    // 动画结束后继续按最终宽度重排。
    app.panels.sidebar.motion = None;
    paint_once(&mut app);
    let closed = geometry(&app);
    assert!(closed.0 > open.0 + 100.0);
    assert!(closed.0 > mid.0);

    // 展开侧栏的方向也实时更新。
    app.panels.sidebar.visible = true;
    app.panels.sidebar.motion = Some(SidebarMotion {
        from: 0.0,
        clock: Clock::stopped(SIDEBAR_ANIMATION, SIDEBAR_ANIMATION / 2),
    });
    paint_once(&mut app);
    let back = geometry(&app);
    assert!(back.0 < closed.0 && back.0 > open.0, "展开动画中途应已缩回");

    app.panels.sidebar.motion = None;
    paint_once(&mut app);
    assert_eq!(geometry(&app), open);
}

/// 模拟在命令模式下按下一个字符键。
fn command_char(app: &mut App, text: &str, cmd: bool) -> bool {
    let key = winit::keyboard::Key::Character(text.into());
    let event = crate::app::input::keyboard::EditorKey {
        key: &key,
        text: None,
        repeat: false,
    };
    app.notebook_key(&event, None, cmd)
}

/// 模拟在命令模式下按下一个命名键。
fn command_named(app: &mut App, key: winit::keyboard::NamedKey, cmd: bool) -> bool {
    let key = winit::keyboard::Key::Named(key);
    let event = crate::app::input::keyboard::EditorKey {
        key: &key,
        text: None,
        repeat: false,
    };
    app.notebook_key(&event, None, cmd)
}

#[test]
fn notebook_command_mode_selects_adds_deletes_and_moves_cells() {
    use winit::keyboard::{ModifiersState, NamedKey};

    let dir = search_folder("notebook-command-mode");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);
    let original = sources(&app);

    // 先退出可能存在的初始焦点，j 从无焦点开始选第一格，再按一次选第二格。
    assert!(command_named(&mut app, NamedKey::Escape, false));
    assert_eq!(app.preview.notebook.focus, None);
    assert!(command_char(&mut app, "j", false));
    assert_eq!(app.preview.notebook.focus, Some(0));
    assert_eq!(app.preview.notebook.selected, vec![0]);
    assert!(command_char(&mut app, "j", false));
    assert_eq!(app.preview.notebook.focus, Some(1));
    assert_eq!(app.preview.notebook.selected, vec![1]);

    // Shift+↓ 扩展选区到第三格；M/Y 改两格类型。
    app.pointer.modifiers = ModifiersState::SHIFT;
    assert!(command_named(&mut app, NamedKey::ArrowDown, false));
    assert_eq!(app.preview.notebook.selected, vec![1, 2]);
    assert_eq!(app.preview.notebook.focus, Some(2));
    app.pointer.modifiers = ModifiersState::empty();
    assert!(command_char(&mut app, "m", false));
    {
        let notebook = app
            .editor
            .active()
            .unwrap()
            .notebook
            .as_ref()
            .unwrap()
            .notebook()
            .unwrap();
        assert!(matches!(
            notebook.cells[1].kind,
            winc_notebook::CellKind::Markdown
        ));
        assert!(matches!(
            notebook.cells[2].kind,
            winc_notebook::CellKind::Markdown
        ));
    }
    assert!(command_char(&mut app, "y", false));
    {
        let notebook = app
            .editor
            .active()
            .unwrap()
            .notebook
            .as_ref()
            .unwrap()
            .notebook()
            .unwrap();
        assert!(matches!(
            notebook.cells[1].kind,
            winc_notebook::CellKind::Code
        ));
        assert!(matches!(
            notebook.cells[2].kind,
            winc_notebook::CellKind::Code
        ));
    }

    // Alt+↑ 把选中的第 2、3 格整体上移一格。
    app.pointer.modifiers = ModifiersState::ALT;
    assert!(command_named(&mut app, NamedKey::ArrowUp, false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(
        sources(&app),
        vec![
            original[1].clone(),
            original[2].clone(),
            original[0].clone()
        ]
    );
    assert_eq!(app.preview.notebook.selected, vec![0, 1]);

    // B 在选区下方插入代码格并进入编辑；A 在上方插入。
    assert!(command_char(&mut app, "b", false));
    assert_eq!(sources(&app).len(), 4);
    assert_eq!(
        app.preview.notebook.edit.as_ref().map(|edit| edit.cell),
        Some(2)
    );
    app.notebook_commit_edit();
    assert!(command_char(&mut app, "a", false));
    assert_eq!(sources(&app).len(), 5);
    assert_eq!(
        app.preview.notebook.edit.as_ref().map(|edit| edit.cell),
        Some(2)
    );
    app.notebook_commit_edit();

    // dd 删除当前选中的格子。
    assert!(command_char(&mut app, "d", false));
    assert!(app.preview.notebook.pending_cell_key.is_some());
    assert!(command_char(&mut app, "d", false));
    assert_eq!(sources(&app).len(), 4);
    assert_eq!(app.preview.notebook.focus, Some(2));

    // 移到第一格，c 复制、v 粘贴到下方；x 剪切后再 Ctrl+Z 一步恢复。
    assert!(command_char(&mut app, "k", false));
    assert!(command_char(&mut app, "k", false));
    assert_eq!(app.preview.notebook.focus, Some(0));
    let first_source = sources(&app)[0].clone();
    assert!(command_char(&mut app, "c", false));
    assert!(command_char(&mut app, "v", false));
    assert_eq!(sources(&app).len(), 5);
    assert_eq!(sources(&app)[1], first_source);
    assert_eq!(app.preview.notebook.selected, vec![1]);
    assert!(command_char(&mut app, "x", false));
    assert_eq!(sources(&app).len(), 4);
    assert!(command_char(&mut app, "z", true));
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 5);

    // L/ l 切换行号并让排版缓存重建。
    paint(&mut app);
    let ui_before = app.preview.notebook.cache.as_ref().unwrap().ui;
    app.pointer.modifiers = ModifiersState::SHIFT;
    assert!(command_char(&mut app, "L", false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(app.preview.notebook.hidden_line_numbers.len(), 5);
    paint(&mut app);
    assert_ne!(app.preview.notebook.cache.as_ref().unwrap().ui, ui_before);
    assert!(command_char(&mut app, "l", false));
    let focus = app.preview.notebook.focus.unwrap();
    assert!(!app.preview.notebook.hidden_line_numbers.contains(&focus));
    assert_eq!(app.preview.notebook.hidden_line_numbers.len(), 4);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_command_mode_run_keys_on_markdown() {
    use winit::keyboard::{ModifiersState, NamedKey};

    let dir = search_folder("notebook-command-run");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    // 选中第一格（Markdown）：Ctrl+Enter 不启动内核。
    assert!(command_named(&mut app, NamedKey::Escape, false));
    assert!(command_char(&mut app, "j", false));
    assert_eq!(app.preview.notebook.focus, Some(0));
    assert!(command_named(&mut app, NamedKey::Enter, true));
    assert!(app.preview.notebook.kernel.client.is_none());
    assert_eq!(app.preview.notebook.focus, Some(0));

    // Shift+Enter 运行并前进到下一格。
    app.pointer.modifiers = ModifiersState::SHIFT;
    assert!(command_named(&mut app, NamedKey::Enter, false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(app.preview.notebook.focus, Some(1));
    assert_eq!(app.preview.notebook.selected, vec![1]);

    // 回到第一格，Alt+Enter 在下方插入新代码格并进入编辑。
    assert!(command_char(&mut app, "k", false));
    assert_eq!(app.preview.notebook.focus, Some(0));
    app.pointer.modifiers = ModifiersState::ALT;
    assert!(command_named(&mut app, NamedKey::Enter, false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(sources(&app).len(), 4);
    assert_eq!(
        app.preview.notebook.edit.as_ref().map(|edit| edit.cell),
        Some(1)
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_edit_actions_transform_cell_and_commit_in_one_undo() {
    use crate::app::preview::notebook::edit::CellEdit;
    use winc_keymap::Action;

    let dir = search_folder("notebook-edit-actions");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": null, "metadata": {}, "outputs": [], "source": ["x = 1"]},
  {"cell_type": "code", "execution_count": null, "metadata": {}, "outputs": [], "source": ["b = 2  \n", "a = 1\t\n", "b = 2  \n", "\n", "c = 3"]}
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    let original = sources(&app);

    // 行整理命令走 App 的编辑动作分发，改的是正在编辑的单元格。
    let source = original[1].clone();
    app.preview.notebook.edit = Some(CellEdit::new(1, source, 0));
    let text = |app: &App| app.preview.notebook.edit.as_ref().unwrap().text.clone();

    assert!(app.notebook_edit_action(Action::TrimTrailingWhitespace));
    assert_eq!(text(&app), "b = 2\na = 1\nb = 2\n\nc = 3");
    assert!(app.notebook_edit_action(Action::RemoveDuplicateLines));
    assert_eq!(text(&app), "b = 2\na = 1\n\nc = 3");
    assert!(app.notebook_edit_action(Action::RemoveBlankLines));
    assert_eq!(text(&app), "b = 2\na = 1\nc = 3");
    assert!(app.notebook_edit_action(Action::SortLinesDescending));
    assert_eq!(text(&app), "c = 3\nb = 2\na = 1");
    assert!(app.notebook_edit_action(Action::SortLinesAscending));
    assert_eq!(text(&app), "a = 1\nb = 2\nc = 3");

    // 单元格内的撤销/重做保留每一步整理命令。
    assert!(app.notebook_edit_action(Action::Undo));
    assert_eq!(text(&app), "c = 3\nb = 2\na = 1");
    assert!(app.notebook_edit_action(Action::Redo));
    assert_eq!(text(&app), "a = 1\nb = 2\nc = 3");

    // 提交后写回这一格；文档撤销一步回到原始源码。
    app.notebook_commit_edit();
    app.wait_for_notebooks();
    assert_eq!(sources(&app)[1], "a = 1\nb = 2\nc = 3");
    let page = app.page_lines();
    let tab = app.editor.active_tab_width();
    let pairs = app.config.auto_pairs;
    app.editor
        .active_mut()
        .unwrap()
        .execute_with_auto_pairs(Command::Undo, page, tab, pairs);
    app.wait_for_notebooks();
    assert_eq!(sources(&app), original);

    // 跳到配对括号：光标紧邻左括号时跳到右括号之前。
    app.preview.notebook.edit = Some(CellEdit::new(1, "f(a[b + 1], c)".to_owned(), 2));
    assert!(app.notebook_edit_action(Action::JumpToBracket));
    assert_eq!(app.preview.notebook.edit.as_ref().unwrap().caret, 13);

    // 列选择：向下、向右扩出跨两行的矩形选区，短行跳过规则由编辑引擎测试覆盖。
    app.preview.notebook.edit = Some(CellEdit::new(1, "alpha\nbeta\ngamma\ndelta".to_owned(), 1));
    assert!(app.notebook_edit_action(Action::ColumnSelectDown));
    assert!(app.notebook_edit_action(Action::ColumnSelectRight));
    let edit = app.preview.notebook.edit.as_ref().unwrap();
    assert!(edit.has_multi());
    let selections = edit.selections();
    assert_eq!(selections.len(), 2);
    assert_eq!((selections[0].start(), selections[0].end()), (7, 8));
    assert_eq!((selections[1].start(), selections[1].end()), (1, 2));
    assert_eq!(edit.text, "alpha\nbeta\ngamma\ndelta");

    // 退出编辑不写回未改动的文字。
    app.preview.notebook.edit = None;
    app.wait_for_notebooks();
    assert_eq!(sources(&app), original);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_find_scans_rendered_markdown_and_outputs_with_filter() {
    use crate::app::preview::notebook::find::{FindPartFilter, MatchPart};
    use winc_layout::SearchButton;

    let dir = search_folder("notebook-find-parts");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "markdown", "metadata": {}, "source": ["# Title\n", "\n", "plain needle here and **bo**ld\n", "\n", "another needle"]},
  {"cell_type": "code", "execution_count": 1, "metadata": {}, "outputs": [
   {"output_type": "stream", "name": "stdout", "text": ["stream \u001b[31mneedle\u001b[0m red\n"]},
   {"output_type": "stream", "name": "stderr", "text": ["err needle\n"]},
   {"output_type": "display_data", "data": {"text/html": "<div><b>html needle</b></div>"}, "metadata": {}},
   {"output_type": "execute_result", "execution_count": 1, "data": {"text/plain": "plain needle"}, "metadata": {}},
   {"output_type": "error", "ename": "ValueError", "evalue": "bad needle", "traceback": ["Traceback (most recent call last):\n", "\u001b[31mValueError\u001b[0m: bad needle"]}
  ], "source": ["run()"]}
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.open_search(false);
    set_query(&mut app, "needle");

    // 全部：Markdown 源码 2 处（渲染后的相同范围已去重），输出 5 处。
    assert_eq!(app.preview.notebook.find.total(), 7);
    assert_eq!(app.preview.notebook.find.part_filter(), FindPartFilter::All);
    {
        let find = &app.preview.notebook.find;
        let cell0 = find.matches_in_cell(0);
        assert_eq!(cell0.len(), 2);
        assert!(
            cell0
                .iter()
                .all(|m| m.part == MatchPart::Source && m.output.is_none())
        );
        let cell1 = find.matches_in_cell(1);
        assert_eq!(cell1.len(), 5);
        assert!(cell1.iter().all(|m| m.part == MatchPart::Output));
        assert_eq!(
            cell1.iter().map(|m| m.output).collect::<Vec<_>>(),
            vec![Some(0), Some(1), Some(2), Some(3), Some(4)]
        );
        // 流输出去掉 ANSI 序列后再匹配。
        assert_eq!((cell1[0].start, cell1[0].end), (7, 13));
        assert_eq!((cell1[1].start, cell1[1].end), (4, 10));
    }

    // 查找条的筛选按钮按「全部 → 源码 → 渲染后的 Markdown → 输出」切换。
    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::Source
    );
    assert_eq!(app.preview.notebook.find.total(), 2);

    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::RenderedMarkdown
    );
    assert_eq!(app.preview.notebook.find.total(), 2);
    {
        let find = &app.preview.notebook.find;
        let source = &sources(&app)[0];
        let first = find.current_match().unwrap();
        assert_eq!(
            (first.cell, first.part, first.output),
            (0, MatchPart::RenderedMarkdown, None)
        );
        for m in find.matches_in_cell(0) {
            assert_eq!(m.part, MatchPart::RenderedMarkdown);
            assert_eq!(&source[m.start..m.end], "needle");
        }
    }

    app.press_search_button(SearchButton::Filter);
    assert_eq!(
        app.preview.notebook.find.part_filter(),
        FindPartFilter::Output
    );
    assert_eq!(app.preview.notebook.find.total(), 5);
    assert!(
        app.preview
            .notebook
            .find
            .matches_in_cell(1)
            .iter()
            .all(|m| m.part == MatchPart::Output)
    );

    app.press_search_button(SearchButton::Filter);
    assert_eq!(app.preview.notebook.find.part_filter(), FindPartFilter::All);
    assert!(app.preview.notebook.find.part_filter().is_all());
    assert_eq!(app.preview.notebook.find.total(), 7);

    // 重新从文档开头搜索（筛选切换会保留仍然存在的当前命中）。
    app.close_search();
    app.open_search(false);
    set_query(&mut app, "needle");
    let first = app.preview.notebook.find.current_match().unwrap();
    assert_eq!((first.cell, first.part), (0, MatchPart::Source));

    // 从第一处源码继续下一处，再到下一格：进入输出命中，选中所属单元格并结束单元格编辑。
    app.find_next(false);
    let second = app.preview.notebook.find.current_match().unwrap();
    assert_eq!((second.cell, second.part), (0, MatchPart::Source));
    app.find_next(false);
    let first_output = app.preview.notebook.find.current_match().unwrap();
    assert_eq!(
        (first_output.cell, first_output.part, first_output.output),
        (1, MatchPart::Output, Some(0))
    );
    assert!(app.preview.notebook.edit.is_none());
    assert_eq!(app.preview.notebook.focus, Some(1));
    assert_eq!(app.preview.notebook.selected, vec![1]);

    // 输出命中只读：替换操作不修改源码，只跳到下一处输出。
    let before = sources(&app);
    app.bars.find.replace_input.set_text("CHANGED");
    app.bars.search.replacement = "CHANGED".to_owned();
    app.replace_current();
    assert_eq!(sources(&app), before);
    let next_output = app.preview.notebook.find.current_match().unwrap();
    assert_eq!(
        (next_output.cell, next_output.part, next_output.output),
        (1, MatchPart::Output, Some(1))
    );
    assert!(app.preview.notebook.edit.is_none());
    for expected in [2usize, 3, 4] {
        app.find_next(false);
        let m = app.preview.notebook.find.current_match().unwrap();
        assert_eq!(
            (m.cell, m.part, m.output),
            (1, MatchPart::Output, Some(expected))
        );
        assert!(app.preview.notebook.edit.is_none());
        assert_eq!(app.preview.notebook.focus, Some(1));
    }

    // 渲染后的 Markdown 命中：进入编辑并选中映射回的源码范围；替换同样不改源码。
    set_query(&mut app, "bold");
    assert_eq!(app.preview.notebook.find.total(), 1);
    let rendered = app.preview.notebook.find.current_match().unwrap();
    assert_eq!(
        (rendered.cell, rendered.part, rendered.output),
        (0, MatchPart::RenderedMarkdown, None)
    );
    assert_eq!(
        edit_selection(&app),
        Some((0, rendered.start, rendered.end))
    );
    {
        let source = &sources(&app)[0];
        assert_eq!(&source[rendered.start..rendered.end], "bo**ld");
    }
    let before = sources(&app);
    app.bars.find.replace_input.set_text("strong");
    app.bars.search.replacement = "strong".to_owned();
    app.replace_current();
    assert_eq!(sources(&app), before);
    assert_eq!(
        edit_selection(&app),
        Some((0, rendered.start, rendered.end))
    );
    assert_eq!(app.preview.notebook.find.total(), 1);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_output_render_cache_reused_across_width_changes() {
    let dir = search_folder("notebook-output-cache");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": 1, "metadata": {}, "outputs": [
   {"output_type": "display_data", "data": {"text/html": "<table><tr><td>hello cache</td></tr></table>"}, "metadata": {}}
  ], "source": ["display(1)"]}
 ],
 "metadata": {}, "nbformat": 4, "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.config.notebook_full_width = Some(true);
    app.panels.sidebar.visible = true;
    app.panels.sidebar.motion = None;
    paint_once(&mut app);
    {
        let first = app.preview.notebook.outputs[0].as_ref().unwrap();
        assert_eq!(first.len(), 1);
        assert!(matches!(
            first[0].rendered.content,
            winc_notebook::Content::Html { .. }
        ));
    }
    // 改宽度重排后仍能复用相同的渲染结果。
    app.panels.sidebar.visible = false;
    paint_once(&mut app);
    let second = app.preview.notebook.outputs[0].as_ref().unwrap();
    assert_eq!(second.len(), 1);
    assert!(matches!(
        second[0].rendered.content,
        winc_notebook::Content::Html { .. }
    ));
}

#[test]
fn notebook_scrollbar_can_be_dragged() {
    use winit::event::MouseButton;

    // 足够多的单元格让内容高于一屏，右侧才出现滚动条。
    let cells: Vec<String> = (0..24)
        .map(|i| {
            let source: Vec<String> = (0..12)
                .map(|line| format!("\"value_{i}_{line} = {line}\n\""))
                .collect();
            format!(
                "{{\"cell_type\": \"code\", \"execution_count\": null, \"metadata\": {{}}, \"outputs\": [], \"source\": [{}]}}",
                source.join(", ")
            )
        })
        .collect();
    let json = format!(
        "{{\"cells\": [{}], \"metadata\": {{}}, \"nbformat\": 4, \"nbformat_minor\": 5}}",
        cells.join(", ")
    );

    let dir = search_folder("notebook-scrollbar-drag");
    let path = dir.join("long.ipynb");
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint_once(&mut app);

    let (track, thumb) = app
        .preview
        .notebook
        .layout
        .scrollbar
        .expect("长笔记本应显示滚动条");
    let max = app.preview.notebook.layout.max_scroll;
    assert!(max > 0.0);
    let x = track.x + track.w / 2.0;
    // 抓住滑块中点，向下拖到轨道中部。
    let from = thumb.y + thumb.h / 2.0;
    let to = track.y + track.h / 2.0;
    app.on_mouse_move(x, from);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_move(x, to);
    app.on_mouse_up(MouseButton::Left);
    // 滑块中点落到轨道中部，滚动量约为一半。
    let expected = max * ((to - thumb.h / 2.0 - track.y) / (track.h - thumb.h)) as f64;
    assert!(
        (app.preview.notebook.scroll - expected).abs() < 2.0,
        "scroll={} expected={}",
        app.preview.notebook.scroll,
        expected
    );

    // 点轨道下部（滑块之外）直接跳到那里。
    app.on_mouse_move(x, track.bottom() - 2.0);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_up(MouseButton::Left);
    assert!(
        app.preview.notebook.scroll > max * 0.9,
        "clicking near the bottom should scroll near the end, got {}",
        app.preview.notebook.scroll
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_clipped_output_scrolls_with_wheel_and_drag() {
    use winit::event::MouseButton;

    // 一条很长的 stdout 输出，超过紧凑高度限制，右侧出现内部滚动条。
    let lines: Vec<String> = (0..240).map(|i| format!("line {i}\n")).collect();
    let text = lines.join("");
    let json = format!(
        "{{\"cells\": [{{\"cell_type\": \"code\", \"execution_count\": 1, \"metadata\": {{}}, \"outputs\": [{{\"output_type\": \"stream\", \"name\": \"stdout\", \"text\": [\"{}\"]}}], \"source\": [\"print('x')\"]}}], \"metadata\": {{}}, \"nbformat\": 4, \"nbformat_minor\": 5}}",
        text
    );

    let dir = search_folder("notebook-output-scroll");
    let path = dir.join("output.ipynb");
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint_once(&mut app);

    let bar = *app
        .preview
        .notebook
        .layout
        .output_scrolls
        .first()
        .expect("长输出应显示内部滚动条");
    assert!(bar.max_scroll > 0.0);

    // 滚轮落在输出正文上时滚输出，而不是整页。
    let page_before = app.preview.notebook.scroll;
    app.on_mouse_move(bar.body.x + bar.body.w / 2.0, bar.body.y + bar.body.h / 2.0);
    app.scroll_notebook(0.0, -120.0);
    let wheeled = app
        .preview
        .notebook
        .output_scroll
        .get(&bar.cell)
        .copied()
        .unwrap_or(0.0);
    assert!(wheeled > 0.0);
    assert_eq!(app.preview.notebook.scroll, page_before);

    // 再画一帧更新几何，然后拖动输出滚动条到底部。
    paint_once(&mut app);
    let bar = *app
        .preview
        .notebook
        .layout
        .output_scrolls
        .first()
        .expect("滚动后仍有内部滚动条");
    let x = bar.track.x + bar.track.w / 2.0;
    app.on_mouse_move(x, bar.thumb.y + bar.thumb.h / 2.0);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_move(x, bar.track.bottom() - 1.0);
    app.on_mouse_up(MouseButton::Left);
    let dragged = app
        .preview
        .notebook
        .output_scroll
        .get(&bar.cell)
        .copied()
        .unwrap_or(0.0);
    assert!(
        dragged > bar.max_scroll * 0.9,
        "dragged={} max={}",
        dragged,
        bar.max_scroll
    );

    // output 只移动 5 px 后到达下边界，剩余 15 px 必须交给整个 notebook。
    let output_max = bar.max_scroll;
    assert!(output_max > 5.0);
    app.preview
        .notebook
        .output_scroll
        .insert(bar.cell, output_max - 5.0);
    app.preview.notebook.layout.max_scroll = 100.0;
    app.preview.notebook.scroll = 0.0;
    app.on_mouse_move(bar.body.x + bar.body.w / 2.0, bar.body.y + bar.body.h / 2.0);
    app.scroll_notebook(0.0, -20.0);
    assert_eq!(
        app.preview.notebook.output_scroll.get(&bar.cell).copied(),
        Some(output_max)
    );
    assert!(
        (app.preview.notebook.scroll - 15.0).abs() < 0.01,
        "剩余 delta 应滚 notebook，实际 scroll={}",
        app.preview.notebook.scroll
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_ime_takes_text_and_commits_to_cell() {
    use crate::app::preview::notebook::edit::CellEdit;
    use winit::event::Ime;

    let dir = search_folder("notebook-ime");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.focus = crate::app::Focus::Editor;
    app.preview.notebook.edit = Some(CellEdit::new(1, "ab".to_owned(), 1));

    assert!(app.takes_text(), "đang sửa cell phải nhận IME");
    app.on_ime(Ime::Preedit("あ".to_owned(), Some((0, 3))));
    assert_eq!(app.ime.preedit, "あ");
    app.on_ime(Ime::Commit("あ".to_owned()));
    assert_eq!(app.preview.notebook.edit.as_ref().unwrap().text, "aあb");
    assert!(app.ime.preedit.is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_runtime_picker_scrolls_and_keeps_rows_above_venv_button() {
    use crate::app::preview::notebook::NotebookButton;
    use crate::app::preview::notebook::kernel::Runtime;

    let dir = search_folder("notebook-runtime-picker");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.preview.notebook.kernel.runtimes = (0..30)
        .map(|i| {
            Runtime::new(
                PathBuf::from(format!("C:/Python{i}/python.exe")),
                Some("3.12.0"),
                format!("/env/{i}"),
            )
        })
        .collect();
    app.preview.notebook.kernel.discovered = true;
    app.preview.notebook.kernel.picker = Some(29);
    paint_once(&mut app);

    let button = app
        .preview
        .notebook
        .layout
        .buttons
        .iter()
        .find(|(_, id)| *id == NotebookButton::CreateVenv)
        .map(|(rect, _)| *rect)
        .expect("解释器列表应显示创建虚拟环境按钮");
    let rows = &app.preview.notebook.layout.runtimes;
    assert!(!rows.is_empty());
    assert!(rows.len() < 30, "列表放不下时应只画可见行");
    assert!(
        rows.iter().any(|(_, index)| *index == 29),
        "当前选中的解释器应滚动到列表可见范围内"
    );
    for (row, _) in rows {
        assert!(
            row.bottom() <= button.y,
            "解释器行 {row:?} 不应盖住创建虚拟环境按钮 {button:?}"
        );
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_picker_other_keys_close_without_cell_action() {
    use crate::app::preview::notebook::kernel::Runtime;

    let dir = search_folder("notebook-picker-key");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);
    let before = sources(&app);

    app.preview.notebook.kernel.runtimes = vec![Runtime::new(
        PathBuf::from("python"),
        Some("3.12.0"),
        "system",
    )];
    app.preview.notebook.kernel.discovered = true;
    app.preview.notebook.kernel.picker = Some(0);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];

    // 列表打开时按 `a`（命令模式下是插入单元格）只应关闭列表，不能改笔记本。
    assert!(command_char(&mut app, "a", false));
    assert!(app.preview.notebook.kernel.picker.is_none());
    assert_eq!(sources(&app), before);
    assert!(app.preview.notebook.edit.is_none());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_cell_edits_keep_kernel_cell_indices_in_sync() {
    use crate::app::preview::notebook::RunningCell;
    use std::collections::VecDeque;
    use winit::keyboard::{ModifiersState, NamedKey};

    let dir = search_folder("notebook-kernel-indices");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    let running_cell = |app: &App| {
        app.preview
            .notebook
            .kernel
            .running
            .as_ref()
            .map(|running| running.cell)
    };
    let queue = |app: &App| {
        app.preview
            .notebook
            .kernel
            .queue
            .iter()
            .copied()
            .collect::<Vec<_>>()
    };

    app.preview.notebook.kernel.running = Some(RunningCell {
        cell: 2,
        id: 7,
        outputs: Vec::new(),
        count: None,
    });
    app.preview.notebook.kernel.queue = VecDeque::from([1]);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];

    // 在格 1 下方插入新格（新格号为 2）：运行中的格 2 移到 3，排队的格 1 不变。
    assert!(command_char(&mut app, "b", false));
    assert_eq!(sources(&app).len(), 4);
    assert_eq!(running_cell(&app), Some(3));
    assert_eq!(queue(&app), vec![1]);
    app.notebook_commit_edit();

    // 删除正在运行的格 3：运行状态清除，排队的格号不受影响。
    app.preview.notebook.focus = Some(3);
    app.preview.notebook.selected = vec![3];
    assert!(command_char(&mut app, "d", false));
    assert!(command_char(&mut app, "d", false));
    assert_eq!(sources(&app).len(), 3);
    assert_eq!(running_cell(&app), None);
    assert_eq!(queue(&app), vec![1]);

    // 把格 1 上移到 0：运行中的格 1 变 0，排队的格 0 变 1。
    app.preview.notebook.kernel.running = Some(RunningCell {
        cell: 1,
        id: 8,
        outputs: Vec::new(),
        count: None,
    });
    app.preview.notebook.kernel.queue = VecDeque::from([0]);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];
    app.pointer.modifiers = ModifiersState::ALT;
    assert!(command_named(&mut app, NamedKey::ArrowUp, false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(running_cell(&app), Some(0));
    assert_eq!(queue(&app), vec![1]);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_undo_redo_keep_kernel_cell_indices_in_sync() {
    use crate::app::preview::notebook::RunningCell;
    use std::collections::VecDeque;
    use winit::keyboard::{ModifiersState, NamedKey};

    let dir = search_folder("notebook-kernel-undo-redo");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    let running_cell = |app: &App| {
        app.preview
            .notebook
            .kernel
            .running
            .as_ref()
            .map(|running| running.cell)
    };
    let queue = |app: &App| {
        app.preview
            .notebook
            .kernel
            .queue
            .iter()
            .copied()
            .collect::<Vec<_>>()
    };

    app.preview.notebook.kernel.running = Some(RunningCell {
        cell: 2,
        id: 7,
        outputs: Vec::new(),
        count: None,
    });
    app.preview.notebook.kernel.queue = VecDeque::from([1]);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];

    // Insert below cell 1, then undo/redo the whole-notebook edit.
    assert!(command_char(&mut app, "b", false));
    app.notebook_commit_edit();
    assert_eq!(running_cell(&app), Some(3));
    assert!(command_char(&mut app, "z", true));
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 3);
    assert_eq!(running_cell(&app), Some(2));
    assert_eq!(queue(&app), vec![1]);

    assert!(command_char(&mut app, "y", true));
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 4);
    assert_eq!(running_cell(&app), Some(3));
    assert_eq!(queue(&app), vec![1]);

    // Moving a cell must remap in both directions as well.
    app.preview.notebook.kernel.running = Some(RunningCell {
        cell: 1,
        id: 8,
        outputs: Vec::new(),
        count: None,
    });
    app.preview.notebook.kernel.queue = VecDeque::from([0]);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];
    app.pointer.modifiers = ModifiersState::ALT;
    assert!(command_named(&mut app, NamedKey::ArrowUp, false));
    app.pointer.modifiers = ModifiersState::empty();
    assert_eq!(running_cell(&app), Some(0));
    assert_eq!(queue(&app), vec![1]);

    assert!(command_char(&mut app, "z", true));
    app.wait_for_notebooks();
    assert_eq!(running_cell(&app), Some(1));
    assert_eq!(queue(&app), vec![0]);

    assert!(command_char(&mut app, "y", true));
    app.wait_for_notebooks();
    assert_eq!(running_cell(&app), Some(0));
    assert_eq!(queue(&app), vec![1]);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_undo_redo_remaps_cell_ui_state() {
    let dir = search_folder("notebook-undo-redo-cell-ui");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];
    assert!(command_char(&mut app, "b", false));
    app.notebook_commit_edit();
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 4);

    // Gắn state vào ô vừa bị đẩy từ 2 lên 3 sau khi insert.
    let state = &mut app.preview.notebook;
    state.outputs_collapsed = [3].into_iter().collect();
    state.outputs_expanded = [3].into_iter().collect();
    state.hidden_line_numbers = [3].into_iter().collect();
    state.output_scroll = [(3, 42.0)].into_iter().collect();
    state.output_drag_cell = Some(3);
    state.selected = vec![3];
    state.focus = Some(3);
    state.selection_anchor = Some(3);

    assert!(command_char(&mut app, "z", true));
    let state = &app.preview.notebook;
    assert!(state.outputs_collapsed.contains(&2));
    assert!(state.outputs_expanded.contains(&2));
    assert!(state.hidden_line_numbers.contains(&2));
    assert_eq!(state.output_scroll.get(&2), Some(&42.0));
    assert_eq!(state.output_drag_cell, Some(2));
    assert_eq!(state.selected, vec![2]);
    assert_eq!(state.focus, Some(2));
    assert_eq!(state.selection_anchor, Some(2));

    assert!(command_char(&mut app, "y", true));
    let state = &app.preview.notebook;
    assert!(state.outputs_collapsed.contains(&3));
    assert!(state.outputs_expanded.contains(&3));
    assert!(state.hidden_line_numbers.contains(&3));
    assert_eq!(state.output_scroll.get(&3), Some(&42.0));
    assert_eq!(state.output_drag_cell, Some(3));
    assert_eq!(state.selected, vec![3]);
    assert_eq!(state.focus, Some(3));
    assert_eq!(state.selection_anchor, Some(3));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_idle_undo_refreshes_snapshot_without_waiting() {
    let dir = search_folder("notebook-idle-undo-snapshot");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];
    assert!(command_char(&mut app, "b", false));
    app.notebook_commit_edit();
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 4);

    // Kernel idle không được bỏ qua việc cập nhật parsed snapshot.
    app.preview.notebook.kernel.running = None;
    app.preview.notebook.kernel.queue.clear();
    assert!(command_char(&mut app, "z", true));
    assert_eq!(
        sources(&app).len(),
        3,
        "undo xong phải dùng snapshot mới ngay, không chạy cell cũ"
    );
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 3);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_rapid_undo_redo_uses_fresh_kernel_snapshot() {
    use crate::app::preview::notebook::RunningCell;
    use std::collections::VecDeque;

    let dir = search_folder("notebook-kernel-rapid-undo-redo");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    let running_cell = |app: &App| {
        app.preview
            .notebook
            .kernel
            .running
            .as_ref()
            .map(|running| running.cell)
    };
    let queue = |app: &App| {
        app.preview
            .notebook
            .kernel
            .queue
            .iter()
            .copied()
            .collect::<Vec<_>>()
    };

    app.preview.notebook.kernel.running = Some(RunningCell {
        cell: 2,
        id: 7,
        outputs: Vec::new(),
        count: None,
    });
    app.preview.notebook.kernel.queue = VecDeque::from([1]);
    app.preview.notebook.focus = Some(1);
    app.preview.notebook.selected = vec![1];
    assert!(command_char(&mut app, "b", false));
    app.notebook_commit_edit();
    assert_eq!(running_cell(&app), Some(3));

    // Không chờ parse nền giữa hai lệnh: redo phải dựa trên trạng thái vừa undo.
    assert!(command_char(&mut app, "z", true));
    assert_eq!(running_cell(&app), Some(2));
    assert_eq!(queue(&app), vec![1]);
    assert!(command_char(&mut app, "y", true));
    assert_eq!(running_cell(&app), Some(3));
    assert_eq!(queue(&app), vec![1]);
    app.wait_for_notebooks();
    assert_eq!(sources(&app).len(), 4);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_pump_preserves_queue_without_kernel_client() {
    use std::collections::VecDeque;

    let dir = search_folder("notebook-pump-queue");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.preview.notebook.kernel.client = None;
    app.preview.notebook.kernel.running = None;
    app.preview.notebook.kernel.queue = VecDeque::from([1, 2]);

    app.notebook_pump();
    assert_eq!(
        app.preview
            .notebook
            .kernel
            .queue
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![1, 2],
        "chưa có client thì không được lấy mất request khỏi hàng đợi"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_draw_preserves_kernel_queue() {
    use std::collections::VecDeque;

    let dir = search_folder("notebook-draw-kernel-queue");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    app.preview.notebook.kernel.queue = VecDeque::from([1, 2]);

    paint(&mut app);
    paint(&mut app);
    assert_eq!(
        app.preview
            .notebook
            .kernel
            .queue
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![1, 2]
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_image_cache_invalidates_only_for_output_version() {
    use crate::app::preview::notebook::ImageKey;
    use std::sync::Arc;
    use winc_preview::image::Pixels;

    let dir = search_folder("notebook-live-image-cache");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    let doc = app.editor.active().unwrap().id;
    let key = ImageKey::Output {
        doc,
        cell: 0,
        output: 0,
        width: 1,
        height: 1,
    };
    app.preview.notebook.images.insert(
        key.clone(),
        Arc::new(Pixels {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }),
    );
    app.preview.notebook.output_scroll.insert(0, 10.0);
    let version = app.preview.notebook.output_version;
    app.preview.notebook.output_version = version.wrapping_add(1);

    // Chỉ output_version đổi, Arc<Notebook> và width không đổi.
    paint_once(&mut app);
    assert!(app.preview.notebook.images.is_empty());
    assert!(app.preview.notebook.output_scroll.is_empty());

    // Source edit chỉ tăng live_version: giữ ảnh và cuộn output của cell khác.
    app.preview.notebook.images.insert(
        key,
        Arc::new(Pixels {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }),
    );
    app.preview.notebook.output_scroll.insert(0, 10.0);
    let version = app.preview.notebook.live_version;
    app.preview.notebook.live_version = version.wrapping_add(1);
    paint_once(&mut app);
    assert_eq!(app.preview.notebook.images.len(), 1);
    assert_eq!(app.preview.notebook.output_scroll.get(&0), Some(&10.0));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_image_output_key_uses_original_index() {
    use crate::app::preview::notebook::ImageKey;

    let dir = search_folder("notebook-image-output-index");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": 1, "metadata": {}, "outputs": [
   {"output_type": "stream", "name": "stdout", "text": [""]},
   {"output_type": "display_data", "data": {"image/png": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}, "metadata": {}}
  ], "source": ["display(1)"]}
 ],
 "metadata": {}, "nbformat": 4, "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint_once(&mut app);

    let has_original = app
        .preview
        .notebook
        .images
        .keys()
        .any(|key| matches!(key, ImageKey::Output { output, .. } if *output == 1));
    let has_filtered = app
        .preview
        .notebook
        .images
        .keys()
        .any(|key| matches!(key, ImageKey::Output { output, .. } if *output == 0));
    assert!(has_original, "ảnh phải dùng chỉ số output gốc là 1");
    assert!(
        !has_filtered,
        "không được dùng chỉ số sau khi lọc output rỗng"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_output_click_does_not_enter_source_edit() {
    let dir = search_folder("notebook-output-click");
    let path = dir.join("demo.ipynb");
    let json = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": 1, "metadata": {}, "outputs": [
   {"output_type": "stream", "name": "stdout", "text": ["old\n"]}
  ], "source": ["print('old')"]}
 ],
 "metadata": {}, "nbformat": 4, "nbformat_minor": 5
}"##;
    std::fs::write(&path, json).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint_once(&mut app);

    let (x, y) = {
        let layout = &app.preview.notebook.layout;
        let slot = layout.cells.first().unwrap();
        let point = (slot.text.0 + 5.0, slot.card.bottom() - 5.0);
        assert!(slot.card.contains(point.0, point.1));
        point
    };
    app.click_notebook(x, y, winit::event::MouseButton::Left);
    assert!(
        app.preview.notebook.edit.is_none(),
        "click vào output không được vào edit source"
    );
    assert_eq!(app.preview.notebook.focus, Some(0));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notebook_toolbar_tips_use_shared_delay_and_button_anchor() {
    let dir = search_folder("notebook-toolbar-tooltip");
    let path = dir.join("demo.ipynb");
    std::fs::write(&path, notebook_json()).unwrap();
    let mut app = app_with(&path, false);
    app.wait_for_notebooks();
    paint(&mut app);

    let (rect, text, id) = app
        .preview
        .notebook
        .layout
        .tips
        .first()
        .cloned()
        .expect("notebook toolbar phải có tooltip");
    app.on_mouse_move(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    assert_eq!(app.pointer.hover, Hover::NotebookTip(id));
    assert!(app.pointer.hover.has_tooltip());
    let since = app
        .overlays
        .tooltip
        .since
        .expect("hover nút notebook phải bắt đầu delay");
    assert_eq!(app.tooltip_delay(), winc_theme::TOOLTIP_DELAY);
    assert!(!app.overlays.tooltip.shown);

    // Di chuột trong cùng nút không được reset delay.
    app.on_mouse_move(rect.x + 2.0, rect.y + 2.0);
    assert_eq!(app.overlays.tooltip.since, Some(since));

    // Sau delay + fade, tooltip chung phải neo đúng vùng nút, không bám chuột.
    app.overlays.tooltip.since =
        Some(std::time::Instant::now() - app.tooltip_delay() - crate::app::animation::TOOLTIP_FADE);
    paint(&mut app);
    let last = app
        .overlays
        .tooltip
        .last
        .borrow()
        .clone()
        .expect("tooltip chung phải được vẽ");
    assert_eq!(last.0, rect);
    assert_eq!(last.1, text);
    assert_eq!(last.2, crate::app::animation::TipPlace::Below);

    // Sau click hoặc khi menu/Picker mở, không được hiện tooltip trở lại.
    app.preview.notebook.tip_hidden = true;
    assert_eq!(
        app.hover_at(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
        Hover::None
    );
    app.preview.notebook.tip_hidden = false;

    app.set_hover(Hover::None);
    assert!(app.overlays.tooltip.since.is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}
