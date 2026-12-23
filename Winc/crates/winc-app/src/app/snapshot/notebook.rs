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
