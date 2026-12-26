//! 笔记本预览的排版和绘制。
//!
//! 进入绘制时按当前宽度、正文字号和配色排版整份笔记本，结果缓存在
//! [`crate::app::preview::notebook::NotebookPreview`] 中；宽度、字号、配色或笔记本内容
//! 变化时才重排。内容按单元格自上而下排成一张长卡片列表：
//!
//! - 顶部工具栏：选择内核（解释器）、运行全部、重启、清空输出和内核状态；
//! - 单元格在圆角卡片中绘制，卡片顶部是类型标签和按钮（运行、在下方插入、删除），
//!   代码格左侧留出一列画执行序号 `[n]:`；
//! - Markdown 单元格和 Markdown/HTML 输出交给 `winc-typeset` 排版，附件图片按显示大小绘制；
//!   正在编辑的 Markdown 单元格改为显示原文；
//! - 代码格按笔记本的语言做语法高亮，逐行显示行号，长行在右侧裁剪；
//! - 输出可以是带 ANSI 颜色的文本、JSON、Markdown/HTML 或图片；超过上限的截断输出末尾
//!   显示一行说明；正在执行的单元格显示已经收到的输出；
//! - 正在编辑的单元格上画出选区和闪烁的光标。
//!
//! 所有坐标都是逻辑像素；滚动由 `app::preview::notebook` 处理，这里只读取滚动位置、写回
//! 可滚动范围，并把按钮和单元格的位置记入 [`crate::app::preview::notebook::NotebookLayout`]。

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_editor::DocumentId;
use winc_i18n::t;
use winc_notebook::{
    AnsiColor, CellKind, Content, Limits, Notebook, Output, StyledText, render_bundle,
    render_output,
};
use winc_preview::image::{Picture, Pixels};
use winc_syntax::TokenKind;
use winc_theme::{PROSE_FONT, Palette};
use winc_typeset::{Colors, Cx, Env, ImageSlot, Item, LaidBlock, Memo, Out, margins};

use crate::app::preview::images::system_glyphs;
use crate::app::preview::markdown::laid::body_size;
use crate::app::preview::notebook::edit::CellEdit;
use crate::app::preview::notebook::{
    CachedOutput, CellContent, CodeLine, ImageKey, LaidCell, LaidOutput, NotebookButton,
    NotebookCache, OutputKind, Prose,
};
use crate::app::{App, Focus};
use crate::icons::{self, Direction, Icon};
use winc_layout::Scrollbar;

/// 正文栏（执行按钮列加卡片）的最大宽度。
const MAX_WIDTH: f32 = 940.0;
/// 区域不窄于 600 逻辑像素时两侧的留白。
const PAGE_PAD: f32 = 24.0;
/// 窄区域（分栏）两侧的留白。
const PAGE_PAD_NARROW: f32 = 8.0;
/// 卡片左侧执行按钮和序号列的宽度。
const GUTTER: f32 = 50.0;
/// 相邻单元格之间的间距。
const CELL_GAP: f32 = 14.0;
/// 第一个单元格上方的留白。
const PAD_TOP: f32 = 14.0;
/// 最后一个单元格下方的留白。
const PAD_BOTTOM: f32 = 24.0;
/// 卡片内代码框四周的留白。
const CARD_MARGIN: f32 = 8.0;
/// 代码框的内边距。
const CODE_PAD_X: f32 = 10.0;
const CODE_PAD_Y: f32 = 6.0;
/// 输出区的上下内边距。
const OUT_PAD_Y: f32 = 6.0;
/// 相邻两条输出之间的间距。
const OUTPUT_GAP: f32 = 8.0;
/// 输出折叠时标题行的高度。
const OUT_HEADER_H: f32 = 24.0;
/// 紧凑显示时输出正文的最大行数。
const OUT_COMPACT_LINES: f32 = 8.0;
/// 截断说明与上方内容之间的间距。
const NOTE_GAP: f32 = 6.0;
/// 图片输出显示高度的上限，超过时按比例缩小。
const MAX_IMAGE_HEIGHT: f32 = 480.0;
/// 笔记本图片位图缓存的总字节上限：超过时先清空缓存再放入新图片，避免多图笔记本占用过多内存。
const MAX_IMAGE_CACHE_BYTES: usize = 8 * 1024 * 1024;
/// 图片输出与附件左侧的合成路径前缀（不会与真实文件路径相同）。
const ATTACHMENT_PREFIX: &str = "\u{1}notebook-attachment:";
/// 右侧竖向操作栏的宽度。
pub(crate) const RAIL_W: f32 = 36.0;
/// 操作栏按钮的边长。
const RAIL_BTN: f32 = 26.0;
/// 解释器列表中每行的高度。
const RUNTIME_ROW_H: f32 = 38.0;
/// Markdown/原始文本卡片的内边距。
const CARD_PAD: f32 = 12.0;
/// 圆角卡片和代码框的圆角半径。
const CARD_RADIUS: f32 = 8.0;
const CODE_RADIUS: f32 = 6.0;

/// 成功/就绪状态用的绿色：按深浅配色各取一种，保证对比度。
fn ok_color(p: &Palette) -> Color {
    if p.dark {
        Color::hex(0x3fb950)
    } else {
        Color::hex(0x1a7f37)
    }
}

/// 卡片底色：浅色主题近白，深色主题略亮于背景。
fn card_background(p: &Palette) -> Color {
    if p.dark {
        Color::hex(0xFFFFFF).alpha(0.04)
    } else {
        Color::hex(0xF6F7F9)
    }
}

/// 代码（及文本输出）的字号：比正文小一级。
fn code_size(base: f32) -> f32 {
    (base * 0.875).round().max(9.0)
}

/// 代码（及文本输出）的行高。
fn code_line_h(base: f32) -> f32 {
    (code_size(base) * 1.5).round()
}

/// 界面文字（折叠说明等）的字号。
fn ui_size(base: f32) -> f32 {
    (base * 0.9).round().max(9.0)
}

/// 界面文字的行高。
fn ui_line_h(base: f32) -> f32 {
    (ui_size(base) * 1.5).round()
}

/// 截断说明的字号。
fn note_size(base: f32) -> f32 {
    (base * 0.75).round().max(9.0)
}

/// 截断说明的行高。
fn note_line_h(base: f32) -> f32 {
    (note_size(base) * 1.5).round()
}

/// 截断的输出末尾为说明多出的高度。
fn note_extra(base: f32, truncated: bool) -> f32 {
    if truncated {
        NOTE_GAP + note_line_h(base)
    } else {
        0.0
    }
}

/// 把颜色写入哈希：排版结果里保存了具体颜色，配色变化时必须重排。
fn hash_color(h: &mut impl Hasher, c: Color) {
    [c.r, c.g, c.b, c.a].map(f32::to_bits).hash(h);
}

/// 配色与深色主题的哈希，用于判断排版缓存是否失效。
fn style_hash(p: &Palette) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.dark.hash(&mut h);
    for c in [
        p.editor_bg,
        p.text,
        p.text_muted,
        p.text_dim,
        p.border,
        p.accent,
        p.error,
        p.warning,
        p.hover,
        p.selection,
        p.scrollbar,
    ] {
        hash_color(&mut h, c);
    }
    // 语法高亮用到的颜色由主题映射得到，逐个取出来哈希。
    for kind in [
        TokenKind::Text,
        TokenKind::Keyword,
        TokenKind::Builtin,
        TokenKind::Type,
        TokenKind::String,
        TokenKind::Escape,
        TokenKind::Number,
        TokenKind::Comment,
        TokenKind::Function,
        TokenKind::Macro,
        TokenKind::Decorator,
        TokenKind::Property,
        TokenKind::Variable,
        TokenKind::Parameter,
        TokenKind::Constant,
        TokenKind::Namespace,
        TokenKind::Operator,
        TokenKind::Interpolation,
        TokenKind::Tag,
        TokenKind::Attribute,
        TokenKind::Heading,
        TokenKind::Emphasis,
        TokenKind::Strong,
        TokenKind::Link,
        TokenKind::Inserted,
        TokenKind::Deleted,
        TokenKind::Warning,
        TokenKind::Separator,
    ] {
        hash_color(&mut h, p.token(kind));
    }
    h.finish()
}

/// 附件图片的合成路径。
fn attachment_path(name: &str) -> PathBuf {
    PathBuf::from(format!("{ATTACHMENT_PREFIX}{name}"))
}

/// 在 `area`（窗口坐标，逻辑像素）里绘制第 `index` 个文档的笔记本预览。
///
/// 还没解析好或解析失败时只铺底色。
pub(in crate::view) fn draw(app: &mut App, frame: &mut Frame<'_>, index: usize, area: Rect) {
    // 终端最大化后编辑区零宽、零高：不排版。
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let palette = Arc::clone(&app.palette);
    let p = &*palette;
    frame.surface(area, p.editor_bg);
    app.preview.notebook.layout.area = area;
    app.preview.notebook.layout.buttons.clear();
    app.preview.notebook.layout.cells.clear();
    app.preview.notebook.layout.runtimes.clear();
    app.preview.notebook.layout.picker = None;
    app.preview.notebook.layout.menu_anchor = None;
    app.preview.notebook.layout.tips.clear();
    app.preview.notebook.layout.scrollbar = None;
    app.preview.notebook.layout.output_scrolls.clear();
    let base = body_size(app);
    let rail_w = RAIL_W.min(area.w);
    let rail = Rect::new(area.right() - rail_w, area.y, rail_w, area.h);
    let content = Rect::new(area.x, area.y, (area.w - rail_w).max(0.0), area.h);
    app.preview.notebook.layout.content = content;
    let (doc_id, base_dir) = {
        let doc = &app.editor.documents[index];
        (
            doc.id,
            doc.path
                .as_deref()
                .and_then(std::path::Path::parent)
                .map(std::path::Path::to_path_buf),
        )
    };
    let notebook = app.editor.documents[index]
        .notebook
        .as_ref()
        .and_then(|view| view.notebook())
        .cloned();
    if let Some(notebook) = notebook
        && content.w > 0.0
        && content.h > 0.0
    {
        let page_pad = if content.w >= 600.0 {
            PAGE_PAD
        } else {
            PAGE_PAD_NARROW
        };
        let available = (content.w - page_pad * 2.0).max(1.0);
        let total = if app.config.notebook_full_width == Some(true) {
            available
        } else {
            available.min(MAX_WIDTH)
        };
        let gutter = GUTTER.min((total * 0.18).max(32.0_f32.min(total * 0.3)));
        let card_width = (total - gutter).max(1.0).floor();
        // 卡片左边缘相对区域左边缘的位置：按卡片本身居中，左右两侧留白相等；
        // 窄窗口里至少给左侧运行按钮留出位置。
        let content_left = ((content.w - card_width) / 2.0)
            .max(gutter / 2.0 + 12.0)
            .round();
        let style = style_hash(p);
        let edit_cell = app.preview.notebook.edit.as_ref().map(|edit| edit.cell);
        let live_version = app.preview.notebook.live_version;
        let output_version = app.preview.notebook.output_version;
        let output_stale = app.preview.notebook.images_output_version != output_version;
        let ui = ui_state_hash(app);
        // 宽度、字号、配色、界面状态变化必须重建整份排版；仅编辑格或内核输出版本变化时，
        // 其余单元格可沿用旧排版，只重排受影响的单元格。
        let structural_stale = app.preview.notebook.cache.as_ref().is_none_or(|cache| {
            cache.doc != doc_id
                || !Arc::ptr_eq(&cache.notebook, &notebook)
                || (cache.width - card_width).abs() > 0.01
                || (cache.base - base).abs() > 0.01
                || cache.style != style
                || cache.ui != ui
        });
        let stale = structural_stale
            || output_stale
            || app.preview.notebook.cache.as_ref().is_some_and(|cache| {
                cache.edit_cell != edit_cell || cache.live_version != live_version
            });
        // 只有文档/解析结果/输出版本变了才清图片缓存；source edit 只改 live_version，
        // 不应重置其他 cell 的 output_scroll 或重新解码图片。
        let images_stale = output_stale
            || app.preview.notebook.cache.as_ref().is_none_or(|cache| {
                cache.doc != doc_id || !Arc::ptr_eq(&cache.notebook, &notebook)
            });
        if images_stale {
            app.preview.notebook.images.clear();
            app.preview.notebook.output_scroll.clear();
            app.preview.notebook.images_output_version = output_version;
        }
        let mut ensure_caret_after_draw = false;
        if stale {
            ensure_caret_after_draw = app.preview.notebook.edit.is_some()
                && (output_stale
                    || app.preview.notebook.cache.as_ref().is_none_or(|cache| {
                        cache.edit_cell != edit_cell || cache.live_version != live_version
                    }));
            let previous = if structural_stale {
                // 先释放旧排版，再建新排版，避免两份同时留在内存里。
                app.preview.notebook.cache = None;
                None
            } else {
                app.preview.notebook.cache.take()
            };
            let editing_source = app
                .preview
                .notebook
                .edit
                .as_ref()
                .map(|edit| edit.text.clone());
            let running = app.preview.notebook.kernel.running.take();
            let collapsed = app.preview.notebook.outputs_collapsed.clone();
            let expanded = app.preview.notebook.outputs_expanded.clone();
            let mut memo = std::mem::take(&mut app.preview.notebook.memo);
            let mut output_cache = std::mem::take(&mut app.preview.notebook.outputs);
            let built = build_cache(
                &mut memo,
                frame,
                p,
                doc_id,
                Arc::clone(&notebook),
                card_width,
                base,
                style,
                content_left,
                base_dir,
                edit_cell,
                editing_source.as_deref(),
                live_version,
                running
                    .as_ref()
                    .map(|running| (running.cell, running.outputs.as_slice())),
                &collapsed,
                &expanded,
                ui,
                gutter,
                &mut output_cache,
                previous,
            );
            app.preview.notebook.memo = memo;
            app.preview.notebook.outputs = output_cache;
            app.preview.notebook.kernel.running = running;
            app.preview.notebook.cache = Some(built);
        }
        if let Some(cache) = app.preview.notebook.cache.as_ref() {
            let max_scroll = f64::from((cache.height - content.h).max(0.0));
            app.preview.notebook.layout.max_scroll = max_scroll;
            let scroll = app.preview.notebook.scroll.clamp(0.0, max_scroll);
            app.preview.notebook.scroll = scroll;
            if let Some(mut cache) = app.preview.notebook.cache.take() {
                // 卡片宽度未变时只更新水平偏移（侧栏动画、窗口缩放），不必重排整份笔记本。
                cache.content_left = content_left;
                draw_cache(app, frame, p, &cache, scroll as f32, content, base);
                app.preview.notebook.cache = Some(cache);
                if ensure_caret_after_draw {
                    // Reflow 后才有正确的 cell.top/layout.max_scroll，下一帧按新 scroll 绘制。
                    app.notebook_ensure_caret_visible();
                }
            }
        }
    }
    draw_rail(app, frame, p, base, rail);
    draw_output_menu(app, frame, p, base, content);
    draw_runtime_picker(app, frame, p, base, area, app.layout.status);
}

/// 影响排版的界面状态（输出折叠/完整显示）的哈希。
fn ui_state_hash(app: &App) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut collapsed: Vec<usize> = app
        .preview
        .notebook
        .outputs_collapsed
        .iter()
        .copied()
        .collect();
    collapsed.sort_unstable();
    let mut expanded: Vec<usize> = app
        .preview
        .notebook
        .outputs_expanded
        .iter()
        .copied()
        .collect();
    expanded.sort_unstable();
    collapsed.hash(&mut h);
    expanded.hash(&mut h);
    let mut hidden: Vec<usize> = app
        .preview
        .notebook
        .hidden_line_numbers
        .iter()
        .copied()
        .collect();
    hidden.sort_unstable();
    hidden.hash(&mut h);
    h.finish()
}

/// 在 `rect` 中心画一个线条图标（图标集里的 12 逻辑像素外形）。
fn draw_icon(frame: &mut Frame<'_>, icon: Icon, rect: Rect, color: Color, clip: Rect) {
    icons::stroke(
        frame,
        icon,
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
        color,
        clip,
    );
}

/// 悬停时画按钮底色。
fn hover_bg(frame: &mut Frame<'_>, rect: Rect, hovered: bool, p: &Palette, clip: Rect) {
    if hovered {
        frame.surface_clipped(rect, 5.0, p.hover, clip);
    }
}

/// 绘制右侧固定的竖向操作栏。
fn draw_rail(app: &mut App, frame: &mut Frame<'_>, p: &Palette, base: f32, rail: Rect) {
    if rail.w <= 0.0 || rail.h <= 0.0 {
        return;
    }
    frame.surface(rail, p.editor_bg);
    frame.rect_clipped(Rect::new(rail.x, rail.y, 1.0, rail.h), 0.0, p.border, rail);
    let Some(notebook) = app
        .editor
        .active()
        .and_then(|doc| doc.notebook.as_ref())
        .and_then(|view| view.notebook())
    else {
        return;
    };
    let (mouse, cursor) = (app.mouse_position(), app.cursor_inside());
    let count = notebook.cells.len();
    let focus = app.preview.notebook.focus;
    let can_move = focus.is_some_and(|f| f < count);
    let can_up = can_move && focus.is_some_and(|f| f > 0);
    let can_down = can_move && focus.is_some_and(|f| f + 1 < count);
    let code_with_outputs: Vec<usize> = notebook
        .cells
        .iter()
        .enumerate()
        .filter(|(_, cell)| cell.kind.is_code() && !cell.outputs.is_empty())
        .map(|(i, _)| i)
        .collect();
    let all_collapsed = !code_with_outputs.is_empty()
        && code_with_outputs
            .iter()
            .all(|i| app.preview.notebook.outputs_collapsed.contains(i));
    let has_outputs = !code_with_outputs.is_empty();
    let running = app.preview.notebook.kernel.running.is_some();
    let has_kernel = app.preview.notebook.kernel.runtime.is_some()
        || app.preview.notebook.kernel.client.is_some();
    let target = focus.unwrap_or_else(|| count.saturating_sub(1));
    let btn = RAIL_BTN.min(rail.w - 6.0).max(16.0);
    let bx = rail.x + (rail.w - btn) / 2.0;
    let mut y = (rail.y + 10.0).max(rail.y);
    let mut tips: Vec<(Rect, String, NotebookButton)> = Vec::new();
    let mut buttons: Vec<(Rect, NotebookButton)> = Vec::new();
    // 一个操作栏按钮：`enabled` 为假时变淡且不接收点击。
    let mut place = |frame: &mut Frame<'_>,
                     y: &mut f32,
                     icon: Icon,
                     id: NotebookButton,
                     enabled: bool,
                     danger: bool,
                     tip: String| {
        let rect = Rect::new(bx, *y, btn, btn);
        *y += btn + 4.0;
        if rect.bottom() > rail.bottom() - 4.0 {
            return;
        }
        let hovered = cursor && rect.contains(mouse.0, mouse.1) && enabled;
        hover_bg(frame, rect, hovered, p, rail);
        let color = if !enabled {
            p.text_dim.alpha(0.4)
        } else if danger && hovered {
            p.error
        } else if hovered {
            p.text
        } else {
            p.text_muted
        };
        draw_icon(frame, icon, rect, color, rail);
        tips.push((rect, tip, id));
        if enabled {
            buttons.push((rect, id));
        }
    };
    let divider = |frame: &mut Frame<'_>, y: &mut f32| {
        *y += 3.0;
        frame.rect_clipped(
            Rect::new(rail.x + 8.0, *y, (rail.w - 16.0).max(1.0), 1.0),
            0.0,
            p.border,
            rail,
        );
        *y += 7.0;
    };
    place(
        frame,
        &mut y,
        Icon::Play,
        NotebookButton::RunAll,
        notebook.cells.iter().any(|c| c.kind.is_code()),
        false,
        t!("preview-notebook-run-all").to_string(),
    );
    place(
        frame,
        &mut y,
        Icon::Refresh,
        NotebookButton::Restart,
        has_kernel,
        false,
        t!("preview-notebook-kernel-restart").to_string(),
    );
    place(
        frame,
        &mut y,
        Icon::Stop,
        NotebookButton::Interrupt,
        running,
        true,
        if running {
            t!("preview-notebook-stop-cell").to_string()
        } else {
            t!("preview-notebook-kernel-interrupt").to_string()
        },
    );
    divider(frame, &mut y);
    place(
        frame,
        &mut y,
        Icon::Eraser,
        NotebookButton::ClearOutputs,
        has_outputs,
        false,
        t!("preview-notebook-clear-outputs").to_string(),
    );
    place(
        frame,
        &mut y,
        if all_collapsed {
            Icon::ExpandAll
        } else {
            Icon::CollapseAll
        },
        NotebookButton::ToggleAllOutputs,
        has_outputs,
        false,
        if all_collapsed {
            t!("preview-notebook-expand-outputs").to_string()
        } else {
            t!("preview-notebook-collapse-outputs").to_string()
        },
    );
    divider(frame, &mut y);
    place(
        frame,
        &mut y,
        Icon::ArrowUp,
        focus
            .map(NotebookButton::MoveUp)
            .unwrap_or(NotebookButton::MoveUp(usize::MAX)),
        can_up,
        false,
        t!("preview-notebook-move-up").to_string(),
    );
    place(
        frame,
        &mut y,
        Icon::ArrowDown,
        focus
            .map(NotebookButton::MoveDown)
            .unwrap_or(NotebookButton::MoveDown(usize::MAX)),
        can_down,
        false,
        t!("preview-notebook-move-down").to_string(),
    );
    divider(frame, &mut y);
    place(
        frame,
        &mut y,
        Icon::Markdown,
        NotebookButton::AddMarkdown(target),
        true,
        false,
        t!("preview-notebook-add-markdown").to_string(),
    );
    place(
        frame,
        &mut y,
        Icon::Code,
        NotebookButton::AddCode(target),
        true,
        false,
        t!("preview-notebook-add-code").to_string(),
    );
    divider(frame, &mut y);
    place(
        frame,
        &mut y,
        Icon::Trash,
        focus
            .map(NotebookButton::Delete)
            .unwrap_or(NotebookButton::Delete(usize::MAX)),
        can_move && count > 1,
        true,
        t!("preview-notebook-delete-cell").to_string(),
    );
    app.preview.notebook.layout.buttons.extend(buttons);
    app.preview.notebook.layout.tips.extend(tips);
    let _ = base;
}

/// 绘制单元格输出的三点菜单（紧凑/完整、清空输出）。
fn draw_output_menu(app: &mut App, frame: &mut Frame<'_>, p: &Palette, base: f32, content: Rect) {
    let Some(cell) = app.preview.notebook.output_menu else {
        return;
    };
    let Some(anchor) = app.preview.notebook.layout.menu_anchor else {
        return;
    };
    let size = ui_size(base);
    let font = Font::ui(size);
    let m = frame.metrics(font);
    let expanded = app.preview.notebook.outputs_expanded.contains(&cell);
    let items: [(String, NotebookButton); 2] = [
        (
            if expanded {
                t!("preview-notebook-output-compact").to_string()
            } else {
                t!("preview-notebook-output-expand").to_string()
            },
            NotebookButton::OutputCompact(cell),
        ),
        (
            t!("preview-notebook-output-clear").to_string(),
            NotebookButton::OutputClear(cell),
        ),
    ];
    let row_h = 30.0;
    let width = 190.0_f32.min((content.w - 12.0).max(120.0));
    let height = items.len() as f32 * row_h + 8.0;
    let mut x = anchor.x;
    if x + width > content.right() - 6.0 {
        x = content.right() - 6.0 - width;
    }
    let x = x.max(content.x + 6.0);
    let mut y = anchor.bottom() + 4.0;
    if y + height > content.bottom() - 6.0 {
        y = (anchor.y - 4.0 - height).max(content.y + 6.0);
    }
    let panel = Rect::new(x, y, width, height);
    let clip = panel.intersect(content);
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return;
    }
    frame.surface_clipped(panel, 6.0, p.popup_bg, clip);
    frame.stroke(&rounded_frame(panel, 6.0), 1.0, p.popup_border, clip);
    let (mx, my) = app.mouse_position();
    let cursor = app.cursor_inside();
    for (i, (label, id)) in items.iter().enumerate() {
        let row = Rect::new(
            panel.x + 4.0,
            panel.y + 4.0 + i as f32 * row_h,
            panel.w - 8.0,
            row_h,
        );
        let hovered = cursor && row.contains(mx, my);
        hover_bg(frame, row, hovered, p, clip);
        let color = if matches!(id, NotebookButton::OutputClear(_)) && hovered {
            p.error
        } else {
            p.text
        };
        let baseline = row.y + (row_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        frame.text(
            font,
            (row.x + 8.0, baseline),
            label,
            color,
            row.intersect(clip),
        );
        app.preview.notebook.layout.buttons.push((row, *id));
    }
}

/// 绘制解释器选择列表（状态栏按钮上方）。
fn draw_runtime_picker(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    base: f32,
    area: Rect,
    status: Rect,
) {
    let Some(selected) = app.preview.notebook.kernel.picker else {
        return;
    };
    let size = ui_size(base);
    let font = Font::ui(size);
    let small = (size * 0.88).round().max(8.0);
    let small_font = Font::ui(small);
    let count = app.preview.notebook.kernel.runtimes.len();
    let anchor = app.preview.notebook.layout.kernel_button;
    let width = 360.0_f32.min((area.w - 24.0).max(120.0));
    let x = anchor
        .map(|rect| rect.x)
        .unwrap_or(area.x + 12.0)
        .clamp(area.x + 8.0, (area.right() - width - 8.0).max(area.x + 8.0));
    let empty_h = 34.0;
    let venv_h = 40.0;
    let rows_h = if count == 0 {
        empty_h
    } else {
        (count as f32 * RUNTIME_ROW_H + 8.0)
            .min((status.y - area.y - 16.0 - venv_h).max(RUNTIME_ROW_H + 8.0))
    };
    let height = rows_h + venv_h;
    let top = (status.y - 4.0 - height).max(area.y + 8.0);
    let panel = Rect::new(x, top, width, height);
    let clip = panel.intersect(area);
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return;
    }
    frame.surface_clipped(panel, 8.0, p.popup_bg, clip);
    let outline = rounded_frame(panel, 8.0);
    frame.stroke(&outline, 1.0, p.popup_border, clip);
    app.preview.notebook.layout.picker = Some(panel);
    if count == 0 {
        let m = frame.metrics(font);
        let baseline = panel.y + (empty_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        frame.text(
            font,
            (panel.x + 12.0, baseline),
            t!("preview-notebook-no-runtime-found"),
            p.text_muted,
            clip,
        );
    }
    let mut rows = Vec::with_capacity(count);
    let m = frame.metrics(font);
    let rows_area = Rect::new(panel.x, panel.y, panel.w, rows_h).intersect(area);
    let capacity = (((rows_h - 8.0).max(0.0)) / RUNTIME_ROW_H).floor().max(1.0) as usize;
    // 解释器太多时只画能放下的行，并滚动到当前选中项可见。
    let first = if count > capacity {
        selected.saturating_sub(capacity - 1).min(count - capacity)
    } else {
        0
    };
    let (mx, my) = app.mouse_position();
    let cursor = app.cursor_inside();
    for (offset, i) in (first..count).enumerate() {
        if offset >= capacity {
            break;
        }
        let runtime = &app.preview.notebook.kernel.runtimes[i];
        let row = Rect::new(
            panel.x + 4.0,
            panel.y + 4.0 + offset as f32 * RUNTIME_ROW_H,
            panel.w - 8.0,
            RUNTIME_ROW_H,
        );
        let row_clip = row.intersect(rows_area);
        if row_clip.w <= 0.0 || row_clip.h <= 0.0 {
            break;
        }
        let hovered = cursor && i != selected && row.contains(mx, my);
        if i == selected {
            frame.surface_clipped(row, 5.0, p.hover, row_clip);
        } else {
            hover_bg(frame, row, hovered, p, row_clip);
        }
        let baseline = row.y + 5.0 + (size - (m.ascent + m.descent)) / 2.0 + m.ascent;
        frame.text(
            font,
            (row.x + 12.0, baseline),
            &runtime.title,
            p.text,
            row_clip,
        );
        let d_base = row.y + RUNTIME_ROW_H - 7.0;
        let detail = format!("{}  {}", runtime.python.display(), runtime.detail);
        frame.text(
            small_font,
            (row.x + 12.0, d_base),
            &detail,
            p.text_dim,
            row_clip,
        );
        rows.push((row, i));
    }
    app.preview.notebook.layout.runtimes.extend(rows);
    // 底部固定一行：创建 `.venv` 环境。
    let sep_y = panel.y + rows_h;
    frame.rect_clipped(
        Rect::new(panel.x + 8.0, sep_y, (panel.w - 16.0).max(1.0), 1.0),
        0.0,
        p.popup_border,
        clip,
    );
    let button = Rect::new(panel.x + 4.0, sep_y + 2.0, panel.w - 8.0, venv_h - 6.0);
    let button_clip = button.intersect(clip);
    if button_clip.h > 0.0 {
        let (mx, my) = app.mouse_position();
        let running = app.preview.notebook.kernel.venv_running;
        let hovered = app.cursor_inside() && button.contains(mx, my) && !running;
        hover_bg(frame, button, hovered, p, button_clip);
        let cy = button.y + button.h / 2.0;
        let label = if running {
            t!("preview-notebook-creating-venv").to_string()
        } else {
            t!("preview-notebook-create-venv").to_string()
        };
        let baseline = cy - (m.ascent + m.descent) / 2.0 + m.ascent;
        let color = if running {
            p.text_dim
        } else if hovered {
            p.text
        } else {
            p.text_muted
        };
        frame.text(
            font,
            (button.x + 12.0, baseline),
            &label,
            color,
            button_clip,
        );
        app.preview
            .notebook
            .layout
            .buttons
            .push((button, NotebookButton::CreateVenv));
    }
}

/// 代码框的高度（不含卡片内边距）。
fn code_box_height(lines: usize, line_h: f32) -> f32 {
    lines.max(1) as f32 * line_h + CODE_PAD_Y * 2.0
}

/// 排版整份笔记本，返回缓存。
#[allow(clippy::too_many_arguments)]
fn build_cache(
    mut memo: &mut Memo,
    frame: &mut Frame<'_>,
    p: &Palette,
    doc: DocumentId,
    notebook: Arc<Notebook>,
    card_width: f32,
    base: f32,
    style: u64,
    content_left: f32,
    base_dir: Option<PathBuf>,
    editing: Option<usize>,
    editing_source: Option<&str>,
    live_version: u64,
    running: Option<(usize, &[Output])>,
    collapsed_outputs: &HashSet<usize>,
    expanded_outputs: &HashSet<usize>,
    ui: u64,
    gutter: f32,
    output_cache: &mut Vec<Option<Vec<CachedOutput>>>,
    previous: Option<NotebookCache>,
) -> NotebookCache {
    memo.prepare(winc_typeset::memo_key(|h| {
        base.to_bits().hash(h);
        card_width.to_bits().hash(h);
        style.hash(h);
    }));
    let limits = Limits::default();
    let box_width = (card_width - CARD_MARGIN * 2.0).max(1.0);
    let prose_width = (card_width - CARD_PAD * 2.0).max(1.0);
    let line_h = code_line_h(base);
    let compact_limit = OUT_COMPACT_LINES * line_h;
    let running_cell = running.map(|(cell, _)| cell);
    // 沿用旧排版时，只有正在编辑过、正在运行或刚运行完的单元格需要重排。
    let (mut previous, mut changed): (Vec<Option<LaidCell>>, Vec<usize>) = match previous {
        Some(prev) => {
            let changed: Vec<usize> = prev
                .edit_cell
                .into_iter()
                .chain(prev.running_cell)
                .collect();
            (prev.cells.into_iter().map(Some).collect(), changed)
        }
        None => (Vec::new(), Vec::new()),
    };
    changed.extend(editing);
    changed.extend(running_cell);
    let mut cells = Vec::with_capacity(notebook.cells.len());
    let mut top = PAD_TOP;
    for (index, cell) in notebook.cells.iter().enumerate() {
        if !changed.contains(&index)
            && let Some(old) = previous.get_mut(index).and_then(Option::take)
        {
            let height = old.height;
            cells.push(LaidCell { top, ..old });
            top += height + CELL_GAP;
            continue;
        }
        // 折叠的单元格只显示一行说明。
        if cell.is_collapsed() {
            let height = CARD_PAD * 2.0 + ui_line_h(base);
            cells.push(LaidCell {
                top,
                height,
                content: CellContent::Empty,
                collapsed: true,
                error: false,
            });
            top += height + CELL_GAP;
            continue;
        }
        let mut error = false;
        let content = match &cell.kind {
            // 正在编辑的 Markdown 单元格显示原文；其余 Markdown 格渲染排版结果。
            CellKind::Markdown if editing == Some(index) => {
                let lines = raw_lines(editing_source.unwrap_or(&cell.source));
                let height = CARD_MARGIN * 2.0 + code_box_height(lines.len(), line_h);
                cells.push(LaidCell {
                    top,
                    height,
                    content: CellContent::Raw(lines),
                    collapsed: false,
                    error: false,
                });
                top += height + CELL_GAP;
                continue;
            }
            CellKind::Markdown => {
                // 解码可用的附件图片，交给排版引擎按 Markdown 里的引用放置。
                let mut attachments: HashMap<PathBuf, Arc<Picture>> = HashMap::new();
                let mut slots: HashMap<PathBuf, ImageSlot> = HashMap::new();
                for name in cell.attachments.keys() {
                    let Some(bundle) = cell.attachments.get(name) else {
                        continue;
                    };
                    let rendered = render_bundle(bundle, &limits);
                    let picture = match rendered.content {
                        Content::Image { data, .. } => {
                            winc_preview::image::load_bytes(&data).ok().map(Arc::new)
                        }
                        Content::Svg(text) => winc_preview::svg::load(
                            &text,
                            base_dir.as_deref(),
                            Some(system_glyphs()),
                        )
                        .ok()
                        .map(Arc::new),
                        _ => None,
                    };
                    let Some(picture) = picture else {
                        continue;
                    };
                    let path = attachment_path(name);
                    slots.insert(
                        path.clone(),
                        ImageSlot::Ready {
                            width: picture.width,
                            height: picture.height,
                            density: picture.density.max(1),
                            picture: Some(Arc::clone(&picture)),
                            pixels: Vec::new(),
                            drawing: Vec::new(),
                        },
                    );
                    attachments.insert(path, picture);
                }
                let image_path = |url: &str| -> Option<PathBuf> {
                    let name = url.strip_prefix("attachment:")?;
                    let path = attachment_path(name);
                    slots.contains_key(&path).then_some(path)
                };
                let prose = lay_prose(
                    &cell.source,
                    prose_width,
                    base,
                    p,
                    frame,
                    &mut memo,
                    &slots,
                    &image_path,
                );
                CellContent::Prose { prose, attachments }
            }
            CellKind::Code => {
                let source = match editing == Some(index) {
                    true => editing_source.unwrap_or(&cell.source),
                    false => &cell.source,
                };
                let highlighted = winc_syntax::by_id(notebook.highlight_language())
                    .map(|language| winc_syntax::highlight_block(language, source));
                let mut lines: Vec<CodeLine> = source
                    .split('\n')
                    .map(|line| CodeLine {
                        text: line.strip_suffix('\r').unwrap_or(line).to_owned(),
                        tokens: Vec::new(),
                    })
                    .collect();
                if let Some(highlighted) = highlighted {
                    for (i, mut tokens) in highlighted.into_iter().enumerate() {
                        if let Some(line) = lines.get_mut(i) {
                            // 词法分析给出的是字符序号；这里一次换算成字节偏移，
                            // 绘制时可以直接用 `text_in` 按整行切片，不必每帧重新扫描。
                            let mut offsets = Vec::with_capacity(line.text.len() + 1);
                            offsets.extend(line.text.char_indices().map(|(at, _)| at));
                            offsets.push(line.text.len());
                            for token in &mut tokens {
                                token.start =
                                    offsets.get(token.start).copied().unwrap_or(line.text.len());
                                token.end =
                                    offsets.get(token.end).copied().unwrap_or(line.text.len());
                            }
                            line.tokens = tokens;
                        }
                    }
                }
                // 正在执行的单元格只显示这次执行已经收到的输出。
                let cell_outputs: &[Output] = match running {
                    Some((running_cell, outputs)) if running_cell == index => outputs,
                    _ => &cell.outputs,
                };
                error = cell_outputs
                    .iter()
                    .any(|output| matches!(output, Output::Error { .. }));
                let hidden = collapsed_outputs.contains(&index);
                let expanded = expanded_outputs.contains(&index);
                let mut outputs = Vec::new();
                if !hidden {
                    let old_outputs = output_cache
                        .get_mut(index)
                        .and_then(Option::take)
                        .unwrap_or_default();
                    let mut cached = Vec::with_capacity(cell_outputs.len());
                    for (at, output) in cell_outputs.iter().enumerate() {
                        let hit = old_outputs.get(at).filter(|entry| entry.output == *output);
                        let rendered = match hit {
                            Some(entry) => entry.rendered.clone(),
                            None => render_output(output, &limits),
                        };
                        let cached_picture = hit.and_then(|entry| entry.picture.clone());
                        if rendered.is_empty() {
                            let truncated = rendered.truncated;
                            cached.push(CachedOutput {
                                output: output.clone(),
                                rendered,
                                picture: cached_picture,
                            });
                            // 只有过大的图片被舍弃时仍留一行说明。
                            if truncated {
                                outputs.push(LaidOutput {
                                    source_index: at,
                                    height: note_extra(base, true),
                                    truncated: true,
                                    kind: OutputKind::Json(String::new()),
                                    error: false,
                                });
                            }
                            continue;
                        }
                        let truncated = rendered.truncated;
                        let is_error = matches!(output, Output::Error { .. });
                        let kind = lay_output(
                            rendered.content.clone(),
                            (box_width - 20.0).max(1.0),
                            base,
                            p,
                            frame,
                            &mut memo,
                            base_dir.as_deref(),
                            cached_picture,
                        );
                        let picture = kind.as_ref().and_then(|kind| match kind {
                            OutputKind::Image { picture, .. } => Some(Arc::clone(picture)),
                            _ => None,
                        });
                        cached.push(CachedOutput {
                            output: output.clone(),
                            rendered,
                            picture,
                        });
                        let Some(kind) = kind else {
                            continue;
                        };
                        let mut height =
                            output_body_height(&kind, base) + note_extra(base, truncated);
                        if is_error {
                            height += 6.0;
                        }
                        outputs.push(LaidOutput {
                            source_index: at,
                            height,
                            truncated,
                            kind,
                            error: is_error,
                        });
                    }
                    if index >= output_cache.len() {
                        output_cache.resize_with(index + 1, || None);
                    }
                    output_cache[index] = Some(cached);
                }
                let has_outputs = !outputs.is_empty() || (hidden && !cell_outputs.is_empty());
                let (outputs_hidden, outputs_height, outputs_clipped) = if !has_outputs {
                    (false, 0.0, false)
                } else if hidden {
                    (true, OUT_HEADER_H, false)
                } else {
                    let full: f32 = outputs.iter().map(|out| out.height).sum::<f32>()
                        + OUTPUT_GAP * outputs.len().saturating_sub(1) as f32;
                    let clipped = !expanded && full > compact_limit + 0.5;
                    let visible = full.min(compact_limit.max(0.0));
                    (false, OUT_HEADER_H + visible + OUT_PAD_Y, clipped)
                };
                let lines_h = lines.len().max(1) as f32 * line_h;
                let code_h = lines_h + CODE_PAD_Y * 2.0;
                let height = if has_outputs {
                    CARD_MARGIN + code_h + 4.0 + 1.0 + outputs_height + CARD_MARGIN
                } else {
                    CARD_MARGIN + code_h + CARD_MARGIN
                };
                cells.push(LaidCell {
                    top,
                    height,
                    content: CellContent::Code {
                        lines,
                        outputs,
                        outputs_hidden,
                        outputs_height,
                        outputs_clipped,
                    },
                    collapsed: false,
                    error,
                });
                top += height + CELL_GAP;
                continue;
            }
            CellKind::Raw | CellKind::Unknown(_) => {
                let source = match editing == Some(index) {
                    true => editing_source.unwrap_or(&cell.source),
                    false => &cell.source,
                };
                let lines = raw_lines(source);
                let height = CARD_MARGIN * 2.0 + code_box_height(lines.len(), line_h);
                cells.push(LaidCell {
                    top,
                    height,
                    content: CellContent::Raw(lines),
                    collapsed: false,
                    error: false,
                });
                top += height + CELL_GAP;
                continue;
            }
        };
        let inner_h = match &content {
            CellContent::Prose { prose, .. } => prose.height,
            CellContent::Raw(lines) => code_box_height(lines.len(), line_h),
            CellContent::Code { .. } | CellContent::Empty => 0.0,
        };
        let height = inner_h + CARD_PAD * 2.0;
        cells.push(LaidCell {
            top,
            height,
            content,
            collapsed: false,
            error,
        });
        top += height + CELL_GAP;
    }
    output_cache.truncate(notebook.cells.len());
    let height = if cells.is_empty() {
        PAD_TOP + ui_line_h(base) + PAD_BOTTOM
    } else {
        top - CELL_GAP + PAD_BOTTOM
    };
    NotebookCache {
        doc,
        notebook,
        width: card_width,
        base,
        style,
        edit_cell: editing,
        live_version,
        running_cell,
        ui,
        cells,
        height,
        content_left,
        content_width: card_width,
        gutter,
    }
}

/// 把源码按行拆开（去掉行尾的 `\r`）。
fn raw_lines(source: &str) -> Vec<String> {
    source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .collect()
}

/// 行号栏需要的数字位数（至少 1）。
fn digits(n: usize) -> usize {
    let mut n = n.max(1);
    let mut count = 1;
    while n >= 10 {
        n /= 10;
        count += 1;
    }
    count
}

/// 在单元格源码上画出查找命中（画在选区与文字下面）：当前命中用 `current_color`。
#[allow(clippy::too_many_arguments)]
fn draw_find_highlights(
    frame: &mut Frame<'_>,
    find: &crate::app::preview::notebook::find::NotebookFind,
    cell: usize,
    source: &str,
    origin: (f32, f32),
    clip: Rect,
    cell_w: f32,
    line_h: f32,
    match_color: Color,
    current_color: Color,
) {
    let matches = find.matches_in_cell(cell);
    if matches.is_empty() || source.is_empty() || clip.h <= 0.0 || clip.w <= 0.0 {
        return;
    }
    let current = find.current_match();
    let starts: Vec<usize> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let content_end = |start: usize, end: usize| {
        let mut end = end.min(source.len());
        if end > start && source.as_bytes()[end - 1] == b'\r' {
            end -= 1;
        }
        end
    };
    let locate = |at: usize| -> (usize, usize) {
        let at = at.min(source.len());
        let line = starts
            .partition_point(|&start| start <= at)
            .saturating_sub(1);
        let line_start = starts.get(line).copied().unwrap_or(0);
        let line_end = starts
            .get(line + 1)
            .map_or(source.len(), |&next| next.saturating_sub(1));
        let line_end = content_end(line_start, line_end);
        let at = at.clamp(line_start, line_end);
        (line, source[line_start..at].chars().count())
    };
    let line_chars = |line: usize| -> usize {
        let start = starts.get(line).copied().unwrap_or(0);
        let end = starts
            .get(line + 1)
            .map_or(source.len(), |&next| next.saturating_sub(1));
        source[start..content_end(start, end)].chars().count()
    };
    for m in matches {
        // 输出命中的范围在输出文本里，不能按源码坐标画；由单元格底色标出。
        if m.part == crate::app::preview::notebook::find::MatchPart::Output {
            continue;
        }
        let color = if current == Some(*m) {
            current_color
        } else {
            match_color
        };
        let (start_line, start_col) = locate(m.start);
        let (end_line, end_col) = locate(m.end);
        for line in start_line..=end_line {
            let from = if line == start_line { start_col } else { 0 };
            let to = if line == end_line {
                end_col
            } else {
                line_chars(line)
            };
            let x = origin.0 + from as f32 * cell_w;
            let y = origin.1 + line as f32 * line_h;
            let w = (to.saturating_sub(from) as f32 * cell_w).max(1.5);
            frame.rect_clipped(Rect::new(x, y, w, line_h), 0.0, color, clip);
        }
    }
}

/// 在正在编辑的单元格上画选区（画在文字下面）。`origin` 是源码第一行第一个字符的左上位置（逻辑像素）。
#[allow(clippy::too_many_arguments)]
fn draw_edit_selection(
    frame: &mut Frame<'_>,
    edit: &CellEdit,
    origin: (f32, f32),
    clip: Rect,
    cell_w: f32,
    line_h: f32,
    color: Color,
) {
    let ranges: Vec<std::ops::Range<usize>> = std::iter::once(edit.selection())
        .chain(edit.extra_selections().iter().map(|s| s.start()..s.end()))
        .filter(|range| range.start < range.end)
        .collect();
    if ranges.is_empty() {
        return;
    }
    let line_count = edit.text.split('\n').count().max(1);
    let line_chars = |line: usize| -> usize {
        edit.text
            .split('\n')
            .nth(line)
            .map_or(0, |text| text.trim_end_matches('\r').chars().count())
    };
    for range in ranges {
        let (start_line, start_col) = edit.line_col(range.start);
        let (end_line, end_col) = edit.line_col(range.end);
        for line in start_line..=end_line.min(line_count.saturating_sub(1)) {
            let from = if line == start_line { start_col } else { 0 };
            let to = if line == end_line {
                end_col
            } else {
                line_chars(line)
            };
            let x = origin.0 + from as f32 * cell_w;
            let y = origin.1 + line as f32 * line_h;
            let w = (to.saturating_sub(from) as f32 * cell_w).max(1.5);
            frame.rect_clipped(Rect::new(x, y, w, line_h), 0.0, color, clip);
        }
    }
}

/// 在正在编辑的单元格上画光标（画在文字上面）：附加光标常亮，主光标按 `blink` 闪烁。
/// 返回主光标所在的矩形（用于安排闪烁重绘）。
fn draw_edit_caret(
    frame: &mut Frame<'_>,
    p: &Palette,
    edit: &CellEdit,
    origin: (f32, f32),
    clip: Rect,
    cell_w: f32,
    line_h: f32,
    blink: bool,
) -> Rect {
    let mut draw = |caret: usize| -> Rect {
        let (line, col) = edit.line_col(caret);
        let x = origin.0 + col as f32 * cell_w;
        let y = origin.1 + line as f32 * line_h;
        let rect = Rect::new(x, y + 1.0, 1.5, (line_h - 2.0).max(2.0));
        frame.rect_clipped(rect, 0.0, p.accent, clip);
        rect.intersect(clip)
    };
    for sel in edit.extra_selections() {
        draw(sel.caret);
    }
    if blink {
        draw(edit.caret)
    } else {
        let (line, col) = edit.line_col(edit.caret);
        Rect::new(
            origin.0 + col as f32 * cell_w,
            origin.1 + line as f32 * line_h,
            1.5,
            line_h,
        )
        .intersect(clip)
    }
}

/// Vẽ văn bản IME đang kompon ở caret của cell và khai báo vùng candidate window.
#[allow(clippy::too_many_arguments)]
fn draw_notebook_preedit(
    app: &mut App,
    frame: &mut Frame<'_>,
    edit: &CellEdit,
    origin: (f32, f32),
    clip: Rect,
    cell_w: f32,
    line_h: f32,
    base: f32,
) {
    let (preedit, cursor) = {
        let preedit = app.preedit_at(Focus::Editor);
        if preedit.is_empty() {
            return;
        }
        let cursor = app.preedit_cursor(preedit);
        (preedit.to_owned(), cursor)
    };
    let (line, col) = edit.line_col(edit.caret);
    let x = origin.0 + col as f32 * cell_w;
    let y = origin.1 + line as f32 * line_h;
    if y > clip.bottom() || y + line_h < clip.y {
        return;
    }
    let font = Font::mono(code_size(base));
    let m = frame.metrics(font);
    let baseline = y + (line_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
    let estimated_w = preedit.chars().count() as f32 * cell_w;
    let end_x = {
        let p = &*app.palette;
        frame.rect_clipped(
            Rect::new(x, y, estimated_w.max(cell_w), line_h),
            0.0,
            p.editor_bg,
            clip,
        );
        let end_x = frame.text_in(
            font,
            (x, baseline),
            &preedit,
            0..preedit.len(),
            p.text,
            clip,
        );
        let cursor_x = cursor.map_or(end_x, |byte| {
            frame.text_in(font, (x, baseline), &preedit, 0..byte, p.text, clip)
        });
        frame.rect_clipped(
            Rect::new(x, baseline + 3.0, (end_x - x).max(cell_w), 1.0),
            0.0,
            p.accent,
            clip,
        );
        if cursor.is_some() {
            frame.rect_clipped(Rect::new(cursor_x, y, 1.5, line_h), 0.0, p.accent, clip);
        }
        end_x
    };
    app.ime.cursor = Some(Rect::new(x, y, (end_x - x).max(cell_w), line_h));
}

/// 代码/文本区域的底色，与卡片底色拉开层次。
fn code_background(p: &Palette) -> Color {
    if p.dark {
        Color::hex(0x000000).alpha(0.32)
    } else {
        Color::hex(0x000000).alpha(0.05)
    }
}

/// 排版一个输出（已渲染成内容），返回可绘制的内容。
#[allow(clippy::too_many_arguments)]
fn lay_output(
    content: Content,
    width: f32,
    base: f32,
    p: &Palette,
    frame: &mut Frame<'_>,
    memo: &mut Memo,
    base_dir: Option<&std::path::Path>,
    cached_picture: Option<Arc<Picture>>,
) -> Option<OutputKind> {
    let empty_slots: HashMap<PathBuf, ImageSlot> = HashMap::new();
    let no_path = |_: &str| -> Option<PathBuf> { None };
    match content {
        Content::Empty => None,
        Content::Text(text) => Some(OutputKind::Text(text)),
        Content::Json(text) => Some(OutputKind::Json(text)),
        Content::Markdown(text) => Some(OutputKind::Prose(lay_prose(
            &text,
            width,
            base,
            p,
            frame,
            memo,
            &empty_slots,
            &no_path,
        ))),
        Content::Html { markdown } => Some(OutputKind::Prose(lay_prose(
            &markdown,
            width,
            base,
            p,
            frame,
            memo,
            &empty_slots,
            &no_path,
        ))),
        Content::Image { data, .. } => {
            let picture = match cached_picture {
                Some(picture) => picture,
                None => Arc::new(winc_preview::image::load_bytes(&data).ok()?),
            };
            Some(image_output(picture, width))
        }
        Content::Svg(text) => match cached_picture {
            Some(picture) => Some(image_output(picture, width)),
            None => match winc_preview::svg::load(&text, base_dir, Some(system_glyphs())) {
                Ok(picture) => Some(image_output(Arc::new(picture), width)),
                Err(_) => Some(OutputKind::Json(text)),
            },
        },
    }
}

/// 把解码好的图片整理成按 `width` 以内、高度不超过 [`MAX_IMAGE_HEIGHT`] 显示的输出。
fn image_output(picture: Arc<Picture>, width: f32) -> OutputKind {
    let density = picture.density.max(1) as f32;
    let natural_w = (picture.width.max(1) as f32 / density).max(1.0);
    let natural_h = (picture.height.max(1) as f32 / density).max(1.0);
    let scale = (width / natural_w)
        .min(1.0)
        .min(MAX_IMAGE_HEIGHT / natural_h)
        .max(0.01);
    let w = (natural_w * scale).max(1.0).round();
    let h = (natural_h * scale).max(1.0).round();
    OutputKind::Image {
        picture,
        width: w,
        height: h,
    }
}

/// 输出正文部分的高度（不含截断说明）。
fn output_body_height(kind: &OutputKind, base: f32) -> f32 {
    let line_h = code_line_h(base);
    match kind {
        OutputKind::Text(text) => text.lines.len().max(1) as f32 * line_h,
        OutputKind::Prose(prose) => prose.height,
        OutputKind::Json(text) => {
            if text.is_empty() {
                0.0
            } else {
                text.split('\n').count() as f32 * line_h
            }
        }
        OutputKind::Image { height, .. } => *height,
    }
}

/// 排版一段 Markdown（Markdown 单元格或 Markdown/HTML 输出）：逐个顶层块排版，记录各块的
/// 上边缘和高度。`images` 是已经可用的图片（Markdown 单元格的附件），`image_path` 把
/// Markdown 中的图片地址换成 `images` 的键。
#[allow(clippy::too_many_arguments)]
fn lay_prose(
    markdown: &str,
    width: f32,
    base: f32,
    p: &Palette,
    frame: &mut Frame<'_>,
    memo: &mut Memo,
    images: &HashMap<PathBuf, ImageSlot>,
    image_path: &dyn Fn(&str) -> Option<PathBuf>,
) -> Prose {
    let parsed = winc_preview::markdown::parse(markdown);
    let width = width.max(1.0);
    let token = |kind| p.token(kind);
    let toggled: HashSet<u64> = HashSet::new();
    let colors = Colors::new(p.text, p.text_muted, p.accent, p.dark);
    let mut cx = Cx {
        frame,
        base,
        prose: PROSE_FONT,
        token: &token,
        surface: p.editor_bg,
        accent: p.accent,
        colors,
        dark: p.dark,
        images,
        image_path,
        wanted: Vec::new(),
        memo,
        toggled: &toggled,
        text: String::new(),
        chars: 0,
        raw: None,
        cell: None,
        preedit: false,
        line_numbers: false,
        code_wrap: true,
        tall: f32::INFINITY,
        repeat: 0,
        toggles: HashMap::new(),
        bleed: (0.0, 0.0),
        heading_number: None,
    };
    let env = Env {
        color: cx.colors.text,
        depth: 0,
    };
    let mut blocks = Vec::with_capacity(parsed.blocks.len());
    let mut tops = Vec::with_capacity(parsed.blocks.len());
    let mut top = 0.0f32;
    let mut below: Option<f32> = None;
    for block in &parsed.blocks {
        let (margin_top, margin_bottom) = margins(block, base, false);
        if let Some(below) = below {
            top += below.max(margin_top);
        }
        cx.text.clear();
        cx.chars = 0;
        cx.toggles.clear();
        cx.memo.take_touched();
        let mut out = Out::default();
        // 与主 Markdown 预览一样，每个顶层块从原点起排，绘制时再加各自的纵坐标。
        let flow = cx.block(block, 0.0, 0.0, width, env, &mut out);
        let mut laid = LaidBlock::new(
            flow.height,
            out.items,
            out.anchors,
            cx.text.as_str().into(),
            cx.chars,
            cx.memo.take_touched(),
        );
        laid.preedit = cx.preedit;
        laid.scrolls = out.scrolls;
        laid.preview = out.preview;
        tops.push(top);
        blocks.push(laid);
        top += flow.height;
        below = Some(margin_bottom);
    }
    Prose {
        blocks,
        tops,
        height: top,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunButtonIcon {
    Play,
    Check,
    Close,
}

fn run_button_icon(error: bool, show_ok: bool, hover: bool) -> RunButtonIcon {
    if hover {
        RunButtonIcon::Play
    } else if error {
        RunButtonIcon::Close
    } else if show_ok {
        RunButtonIcon::Check
    } else {
        RunButtonIcon::Play
    }
}

/// Vị trí của `[n]` bên dưới nút chạy.
struct ExecutionLabelLayout {
    start: f32,
    baseline: f32,
}

fn execution_label_layout(
    gcx: f32,
    gutter_left: f32,
    gutter: f32,
    button_bottom: f32,
    label_width: f32,
    ascent: f32,
    descent: f32,
) -> ExecutionLabelLayout {
    let centered = gcx - label_width / 2.0;
    let start = centered
        .min(gutter_left + gutter - label_width - 2.0)
        .max(gutter_left + 2.0);
    // Giữ khoảng thở giữa nút chạy và `[n]`.
    let label_top = button_bottom + 7.0;
    let baseline = label_top + (ascent + descent) / 2.0 + 1.0;
    ExecutionLabelLayout { start, baseline }
}

/// 绘制排好版的整份笔记本。
fn draw_cache(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    cache: &NotebookCache,
    scroll: f32,
    area: Rect,
    base: f32,
) {
    let doc = cache.doc;
    let card_bg = card_background(p);
    let card_x = (area.x + cache.content_left).round();
    let card_w = cache.content_width;
    let box_w = (card_w - CARD_MARGIN * 2.0).max(1.0);
    // 临时取出正在编辑的单元格，绘制结束后放回，不每帧复制整段源码和撤销栈。
    let editing = app.preview.notebook.edit.take();
    let running = app.preview.notebook.kernel.running.as_ref().map(|r| r.cell);
    let queued = std::mem::take(&mut app.preview.notebook.kernel.queue);
    let focused = app.preview.notebook.focus;
    let selected_cells = app.preview.notebook.selected.clone();
    let hidden_numbers = app.preview.notebook.hidden_line_numbers.clone();
    let line_h = code_line_h(base);
    let cell_w = frame.metrics(Font::mono(code_size(base))).cell.max(1.0);
    let selection_color = if app.editor_focused() {
        p.selection
    } else {
        p.selection_inactive
    };
    let caret_blink = app.blink.visible;
    let (mx, my) = app.mouse_position();
    let cursor = app.cursor_inside();
    app.preview.notebook.layout.cell_width = cell_w;
    app.preview.notebook.layout.line_height = line_h;
    let row_w = (area.w - RAIL_W.min(area.w)).max(0.0);
    // 所有单元格的位置（含屏幕外的），点击时按它把坐标换成行列。
    for (ci, cell) in cache.cells.iter().enumerate() {
        let y = (area.y + cell.top - scroll).round();
        let card = Rect::new(card_x, y, card_w, cell.height);
        let lines = match &cell.content {
            CellContent::Code { lines, .. } => lines.len().max(1),
            CellContent::Raw(lines) => lines.len().max(1),
            CellContent::Prose { .. } | CellContent::Empty => cache
                .notebook
                .cells
                .get(ci)
                .map(|c| c.source.split('\n').count().max(1))
                .unwrap_or(1),
        };
        let (text_x, text_y) = match &cell.content {
            CellContent::Code { lines, .. } => {
                let num_w = if hidden_numbers.contains(&ci) {
                    0.0
                } else {
                    digits(lines.len().max(1)) as f32 * cell_w + 12.0
                };
                (
                    card_x + CARD_MARGIN + CODE_PAD_X + num_w,
                    y + CARD_MARGIN + CODE_PAD_Y,
                )
            }
            CellContent::Raw(_) => (
                card_x + CARD_MARGIN + CODE_PAD_X,
                y + CARD_MARGIN + CODE_PAD_Y,
            ),
            _ => (card_x + CARD_PAD, y + CARD_PAD),
        };
        app.preview
            .notebook
            .layout
            .cells
            .push(crate::app::preview::notebook::CellSlot {
                cell: ci,
                card,
                row: Rect::new(area.x, y, row_w, cell.height),
                text: (text_x, text_y),
                lines,
                editable: !cell.collapsed,
            });
    }
    if cache.cells.is_empty() {
        let size = ui_size(base);
        let line = ui_line_h(base);
        let m = frame.metrics(Font::ui(size));
        let top = area.y + PAD_TOP;
        let baseline = top + (line - (m.ascent + m.descent)) / 2.0 + m.ascent;
        frame.text(
            Font::ui(size),
            (card_x + CARD_PAD, baseline),
            t!("preview-notebook-empty"),
            p.text_muted,
            area,
        );
        app.preview.notebook.edit = editing;
        app.preview.notebook.kernel.queue = queued;
        return;
    }
    let first = cache
        .cells
        .partition_point(|cell| cell.top + cell.height < scroll);
    for (ci, cell) in cache.cells.iter().enumerate().skip(first) {
        let y = (area.y + cell.top - scroll).round();
        if y > area.bottom() {
            break;
        }
        let card = Rect::new(card_x, y, card_w, cell.height);
        let active = focused == Some(ci) || editing.as_ref().is_some_and(|e| e.cell == ci);
        let selected = selected_cells.contains(&ci);
        // 卡片：圆角、浅底色；选中或正在编辑时描强调色的边。
        frame.rect_clipped(card, CARD_RADIUS, card_bg, area);
        if selected && !active {
            frame.surface_clipped(card, CARD_RADIUS, p.selection.alpha(0.35), area);
        }
        // 渲染后的 Markdown 或输出里有命中时给整格铺一层查找底色，当前（非源码）命中更深。
        let cell_matches = app.preview.notebook.find.matches_in_cell(ci);
        if cell_matches
            .iter()
            .any(|m| m.part != crate::app::preview::notebook::find::MatchPart::Source)
        {
            let current_extra = app.preview.notebook.find.current_match().is_some_and(|m| {
                m.cell == ci
                    && m.part != crate::app::preview::notebook::find::MatchPart::Source
                    && cell_matches.contains(&m)
            });
            frame.surface_clipped(
                card,
                CARD_RADIUS,
                if current_extra {
                    p.search_current
                } else {
                    p.search_match
                },
                area,
            );
        }
        let border_color = if active || selected {
            p.accent
        } else {
            p.border
        };
        frame.stroke(
            &rounded_frame(card, CARD_RADIUS),
            if active {
                1.6
            } else if selected {
                1.3
            } else {
                1.0
            },
            border_color,
            area,
        );
        let inner_left = card_x + CARD_PAD;
        let inner_w = (card_w - CARD_PAD * 2.0).max(1.0);
        // 内容裁剪到卡片内侧，圆角外的内容不画出来。
        let card_clip = Rect::new(
            card.x + 1.5,
            card.y + 1.5,
            (card.w - 3.0).max(0.0),
            (card.h - 3.0).max(0.0),
        )
        .intersect(area);
        if card_clip.w <= 0.0 || card_clip.h <= 0.0 {
            continue;
        }
        // 错误格：左侧一条红条。
        if cell.error {
            let bar = Rect::new(card.x + 1.5, card.y + 8.0, 3.0, (card.h - 16.0).max(6.0));
            frame.rect_clipped(bar, 1.5, p.error, card_clip);
        }
        if cell.collapsed {
            let size = ui_size(base);
            let line = ui_line_h(base);
            let m = frame.metrics(Font::ui(size));
            let baseline = y + CARD_PAD + (line - (m.ascent + m.descent)) / 2.0 + m.ascent;
            frame.text(
                Font::ui(size),
                (inner_left, baseline),
                t!("preview-notebook-collapsed"),
                p.text_muted,
                card_clip,
            );
            continue;
        }
        match &cell.content {
            CellContent::Prose { prose, attachments } => {
                let clip =
                    Rect::new(inner_left, y + CARD_PAD, inner_w, prose.height).intersect(card_clip);
                if let Some(edit) = editing.as_ref().filter(|edit| edit.cell == ci) {
                    draw_find_highlights(
                        frame,
                        &app.preview.notebook.find,
                        ci,
                        &edit.text,
                        (inner_left, y + CARD_PAD),
                        clip,
                        cell_w,
                        line_h,
                        p.search_match,
                        p.search_current,
                    );
                    draw_edit_selection(
                        frame,
                        edit,
                        (inner_left, y + CARD_PAD),
                        clip,
                        cell_w,
                        line_h,
                        selection_color,
                    );
                }
                draw_prose(
                    app,
                    frame,
                    p,
                    prose,
                    Some(attachments),
                    inner_left,
                    y + CARD_PAD,
                    clip,
                    doc,
                    ci,
                    base,
                );
            }
            CellContent::Raw(lines) => {
                let box_rect = Rect::new(
                    card_x + CARD_MARGIN,
                    y + CARD_MARGIN,
                    box_w,
                    (cell.height - CARD_MARGIN * 2.0).max(0.0),
                );
                frame.rect_clipped(box_rect, CODE_RADIUS, code_background(p), card_clip);
                frame.stroke(
                    &rounded_frame(box_rect, CODE_RADIUS),
                    1.0,
                    p.border,
                    card_clip,
                );
                let text_left = box_rect.x + CODE_PAD_X;
                let text_w = (box_rect.w - CODE_PAD_X * 2.0).max(1.0);
                let find_source = editing
                    .as_ref()
                    .filter(|edit| edit.cell == ci)
                    .map(|edit| edit.text.as_str())
                    .or_else(|| cache.notebook.cells.get(ci).map(|c| c.source.as_str()));
                if let Some(source) = find_source {
                    draw_find_highlights(
                        frame,
                        &app.preview.notebook.find,
                        ci,
                        source,
                        (text_left, box_rect.y + CODE_PAD_Y),
                        card_clip,
                        cell_w,
                        line_h,
                        p.search_match,
                        p.search_current,
                    );
                }
                if let Some(edit) = editing.as_ref().filter(|edit| edit.cell == ci) {
                    draw_edit_selection(
                        frame,
                        edit,
                        (text_left, box_rect.y + CODE_PAD_Y),
                        card_clip,
                        cell_w,
                        line_h,
                        selection_color,
                    );
                }
                draw_raw(
                    frame,
                    p,
                    lines,
                    text_left,
                    box_rect.y + CODE_PAD_Y,
                    text_w,
                    base,
                    card_clip,
                );
            }
            CellContent::Code {
                lines,
                outputs,
                outputs_hidden,
                outputs_height,
                outputs_clipped,
            } => {
                let is_running = running == Some(ci);
                let is_queued = !is_running && queued.contains(&ci);
                let count = cache
                    .notebook
                    .cells
                    .get(ci)
                    .and_then(|cell| cell.execution_count);
                let show_ok = !is_running && !is_queued && count.is_some() && !cell.error;
                let gutter_left = card_x - cache.gutter;
                let gcx = gutter_left + cache.gutter / 2.0;
                // 左侧圆形运行按钮：运行中显示旋转弧（点击中断），排队显示时钟，空闲显示播放。
                let btn_r = 10.0_f32.min((cache.gutter * 0.36).max(8.0));
                let btn_rect =
                    Rect::new(gcx - btn_r, y + CARD_MARGIN + 2.0, btn_r * 2.0, btn_r * 2.0);
                let over_btn = cursor && btn_rect.contains(mx, my);
                if is_running {
                    let bg = if over_btn { p.error } else { p.accent_fill };
                    frame.surface_clipped(btn_rect, btn_r, bg, area);
                    icons::spinner(
                        frame,
                        (gcx, btn_rect.y + btn_r),
                        (btn_r - 6.0).max(2.0),
                        icons::spin_turn(),
                        p.text_on_accent,
                        area,
                    );
                    app.preview
                        .notebook
                        .layout
                        .buttons
                        .push((btn_rect, NotebookButton::Interrupt));
                    app.preview.notebook.layout.tips.push((
                        btn_rect,
                        t!("preview-notebook-stop-cell").to_string(),
                        NotebookButton::Interrupt,
                    ));
                } else if is_queued {
                    frame.surface_clipped(btn_rect, btn_r, card_bg, area);
                    frame.stroke(
                        &[Stroke::Circle(gcx, btn_rect.y + btn_r, btn_r - 0.5)],
                        1.2,
                        p.border,
                        area,
                    );
                    draw_icon(frame, Icon::Clock, btn_rect, p.text_muted, area);
                } else {
                    if over_btn {
                        frame.surface_clipped(btn_rect, btn_r, p.accent, area);
                    } else {
                        frame.surface_clipped(btn_rect, btn_r, card_bg, area);
                        frame.stroke(
                            &[Stroke::Circle(gcx, btn_rect.y + btn_r, btn_r - 0.5)],
                            1.2,
                            p.border,
                            area,
                        );
                    }
                    let center = (gcx, btn_rect.y + btn_r);
                    let icon = run_button_icon(cell.error, show_ok, over_btn);
                    let icon_color = if over_btn {
                        p.text_on_accent
                    } else {
                        match icon {
                            RunButtonIcon::Check => ok_color(p),
                            RunButtonIcon::Close => p.error,
                            RunButtonIcon::Play => p.accent,
                        }
                    };
                    match icon {
                        RunButtonIcon::Check => icons::check(frame, center, 10.0, icon_color, area),
                        RunButtonIcon::Close => icons::close(frame, center, 9.0, icon_color, area),
                        RunButtonIcon::Play => icons::play_solid(frame, center, icon_color, area),
                    }
                    app.preview
                        .notebook
                        .layout
                        .buttons
                        .push((btn_rect, NotebookButton::Run(ci)));
                    app.preview.notebook.layout.tips.push((
                        btn_rect,
                        t!("preview-notebook-run-cell").to_string(),
                        NotebookButton::Run(ci),
                    ));
                }
                // 执行序号单独放在运行按钮下方；tick/x đã nằm trong nút chạy.
                let label = if is_running {
                    "[*]".to_owned()
                } else {
                    match count {
                        Some(n) => format!("[{n}]"),
                        None => "[ ]".to_owned(),
                    }
                };
                let mono = Font::mono((base * 0.78).round().max(9.0));
                let lm = frame.metrics(mono);
                let lw = frame.measure(mono, &label);
                let execution = execution_label_layout(
                    gcx,
                    gutter_left,
                    cache.gutter,
                    btn_rect.bottom(),
                    lw,
                    lm.ascent,
                    lm.descent,
                );
                let label_color = if is_running { p.accent } else { p.text_dim };
                frame.text(
                    mono,
                    (execution.start, execution.baseline),
                    &label,
                    label_color,
                    area,
                );
                // 代码框：浅底色、细边。
                let lines_h = lines.len().max(1) as f32 * line_h;
                let code_h = lines_h + CODE_PAD_Y * 2.0;
                let box_rect = Rect::new(card_x + CARD_MARGIN, y + CARD_MARGIN, box_w, code_h);
                frame.rect_clipped(box_rect, CODE_RADIUS, code_background(p), card_clip);
                frame.stroke(
                    &rounded_frame(box_rect, CODE_RADIUS),
                    1.0,
                    p.border,
                    card_clip,
                );
                let text_left = box_rect.x + CODE_PAD_X;
                let text_top = box_rect.y + CODE_PAD_Y;
                let text_w = (box_rect.w - CODE_PAD_X * 2.0).max(1.0);
                let lines_clip =
                    Rect::new(text_left, text_top, text_w, lines_h).intersect(card_clip);
                let show_numbers = !hidden_numbers.contains(&ci);
                let num_w = if show_numbers {
                    digits(lines.len().max(1)) as f32 * cell_w + 12.0
                } else {
                    0.0
                };
                let text_origin = (text_left + num_w, text_top);
                let find_source = editing
                    .as_ref()
                    .filter(|edit| edit.cell == ci)
                    .map(|edit| edit.text.as_str())
                    .or_else(|| cache.notebook.cells.get(ci).map(|c| c.source.as_str()));
                if let Some(source) = find_source {
                    draw_find_highlights(
                        frame,
                        &app.preview.notebook.find,
                        ci,
                        source,
                        text_origin,
                        lines_clip,
                        cell_w,
                        line_h,
                        p.search_match,
                        p.search_current,
                    );
                }
                if let Some(edit) = editing.as_ref().filter(|edit| edit.cell == ci) {
                    let origin = text_origin;
                    draw_edit_selection(
                        frame,
                        edit,
                        origin,
                        lines_clip,
                        cell_w,
                        line_h,
                        selection_color,
                    );
                }
                draw_code_lines(
                    frame,
                    p,
                    lines,
                    text_left,
                    text_top,
                    text_w,
                    base,
                    lines_clip,
                    show_numbers,
                );
                // 输出区：贴在代码下方，用 1px 横线隔开。
                let has_outputs = *outputs_hidden || !outputs.is_empty();
                if has_outputs {
                    let divider_y = box_rect.bottom() + 4.0;
                    frame.rect_clipped(
                        Rect::new(card_x + CARD_MARGIN, divider_y, box_w, 1.0),
                        0.0,
                        p.border,
                        card_clip,
                    );
                    let output_top = divider_y + 1.0;
                    // 左侧的折叠箭头和三点菜单。
                    let hb = 18.0_f32;
                    let hy = output_top + 2.0;
                    let chev = Rect::new(card_x + CARD_MARGIN + 2.0, hy, hb, hb);
                    let chev_hover = cursor && chev.contains(mx, my);
                    hover_bg(frame, chev, chev_hover, p, card_clip);
                    icons::chevron(
                        frame,
                        (chev.x + chev.w / 2.0, chev.y + chev.h / 2.0),
                        7.0,
                        if *outputs_hidden {
                            Direction::Right
                        } else {
                            Direction::Down
                        },
                        if chev_hover { p.text } else { p.text_muted },
                        card_clip,
                    );
                    app.preview
                        .notebook
                        .layout
                        .buttons
                        .push((chev, NotebookButton::ToggleOutput(ci)));
                    app.preview.notebook.layout.tips.push((
                        chev,
                        t!("preview-notebook-output-toggle").to_string(),
                        NotebookButton::ToggleOutput(ci),
                    ));
                    let dots = Rect::new(chev.right() + 1.0, hy, hb, hb);
                    let dots_hover = cursor && dots.contains(mx, my);
                    let menu_open = app.preview.notebook.output_menu == Some(ci);
                    if menu_open {
                        frame.surface_clipped(dots, 4.0, p.hover, card_clip);
                    } else {
                        hover_bg(frame, dots, dots_hover, p, card_clip);
                    }
                    icons::more(
                        frame,
                        (dots.x + dots.w / 2.0, dots.y + dots.h / 2.0),
                        if dots_hover || menu_open {
                            p.text
                        } else {
                            p.text_muted
                        },
                        card_clip,
                    );
                    app.preview
                        .notebook
                        .layout
                        .buttons
                        .push((dots, NotebookButton::OutputMenu(ci)));
                    app.preview.notebook.layout.tips.push((
                        dots,
                        t!("preview-notebook-output-menu").to_string(),
                        NotebookButton::OutputMenu(ci),
                    ));
                    if menu_open {
                        app.preview.notebook.layout.menu_anchor = Some(dots);
                    }
                    if *outputs_hidden {
                        let small = Font::ui(note_size(base));
                        let sm = frame.metrics(small);
                        let baseline = hy + (hb - (sm.ascent + sm.descent)) / 2.0 + sm.ascent;
                        frame.text(
                            small,
                            (dots.right() + 6.0, baseline),
                            t!("preview-notebook-output-hidden"),
                            p.text_dim,
                            card_clip,
                        );
                    } else {
                        let out_left = card_x + CARD_MARGIN + 10.0;
                        let out_w = (box_w - 20.0).max(1.0);
                        let out_top = output_top + OUT_HEADER_H;
                        let visible = (outputs_height - OUT_HEADER_H - OUT_PAD_Y).max(0.0);
                        let body_clip =
                            Rect::new(out_left, out_top, out_w, visible).intersect(card_clip);
                        // 被裁剪的输出区可以内部滚动：总高度超过可见高度时保留偏移量。
                        let full_h: f32 = outputs.iter().map(|out| out.height).sum::<f32>()
                            + OUTPUT_GAP * outputs.len().saturating_sub(1) as f32;
                        let max_out_scroll = if *outputs_clipped {
                            (full_h - visible).max(0.0)
                        } else {
                            0.0
                        };
                        let out_scroll = app
                            .preview
                            .notebook
                            .output_scroll
                            .get(&ci)
                            .copied()
                            .unwrap_or(0.0)
                            .clamp(0.0, max_out_scroll);
                        let mut oy = out_top - out_scroll;
                        for out in outputs.iter() {
                            if oy >= out_top + visible {
                                break;
                            }
                            if oy + out.height >= body_clip.y {
                                draw_output(
                                    app,
                                    frame,
                                    p,
                                    doc,
                                    ci,
                                    out.source_index,
                                    out,
                                    out_left,
                                    oy,
                                    out_w,
                                    base,
                                    body_clip,
                                );
                            }
                            oy += out.height + OUTPUT_GAP;
                        }
                        if *outputs_clipped && max_out_scroll > 0.0 && visible > 0.0 {
                            let track_h = visible.max(1.0);
                            let x = card.right() - CARD_MARGIN - 5.0;
                            let track = Rect::new(x, out_top, 3.0, track_h);
                            frame.rect_clipped(track, 1.5, p.border.alpha(0.7), card_clip);
                            let thumb_h = (track_h * (visible / full_h)).clamp(14.0, track_h);
                            let t = (out_scroll / max_out_scroll).clamp(0.0, 1.0);
                            let thumb =
                                Rect::new(x, out_top + (track_h - thumb_h) * t, 3.0, thumb_h);
                            let dragging = app.notebook_output_dragging(ci);
                            let hovered = cursor && thumb.contains(mx, my);
                            let color = if dragging || hovered {
                                p.scrollbar_active
                            } else {
                                p.scrollbar
                            };
                            frame.rect_clipped(thumb, 1.5, color, card_clip);
                            app.preview.notebook.layout.output_scrolls.push(
                                crate::app::preview::notebook::OutputScrollBar {
                                    cell: ci,
                                    body: body_clip,
                                    track,
                                    thumb,
                                    max_scroll: max_out_scroll,
                                },
                            );
                        }
                    }
                }
                // 正在编辑时的光标（画在文字上面）。
                if let Some(edit) = editing.as_ref().filter(|edit| edit.cell == ci) {
                    let origin = text_origin;
                    let blink_rect = draw_edit_caret(
                        frame,
                        p,
                        edit,
                        origin,
                        lines_clip,
                        cell_w,
                        line_h,
                        caret_blink,
                    );
                    draw_notebook_preedit(
                        app, frame, edit, origin, lines_clip, cell_w, line_h, base,
                    );
                    app.note_blink_rect(blink_rect);
                }
            }
            CellContent::Empty => {}
        }
        // 原始文本（正在编辑的 Markdown）和 Markdown 单元格上的选区和光标。
        if let Some(edit) = &editing
            && edit.cell == ci
            && matches!(
                cell.content,
                CellContent::Raw(_) | CellContent::Prose { .. }
            )
        {
            let origin = match &cell.content {
                CellContent::Raw(_) => (
                    card_x + CARD_MARGIN + CODE_PAD_X,
                    y + CARD_MARGIN + CODE_PAD_Y,
                ),
                _ => (inner_left, y + CARD_PAD),
            };
            let blink_rect = draw_edit_caret(
                frame,
                p,
                edit,
                origin,
                card_clip,
                cell_w,
                line_h,
                caret_blink,
            );
            draw_notebook_preedit(app, frame, edit, origin, card_clip, cell_w, line_h, base);
            app.note_blink_rect(blink_rect);
        }
    }
    // 右侧的细滚动条：内容高于一屏时显示滑块，并记下轨道和滑块区域供拖动命中测试。
    if cache.height > area.h {
        let track = Rect::new(
            area.right() - 10.0,
            area.y + 6.0,
            6.0,
            (area.h - 12.0).max(8.0),
        );
        let thumb_h = (track.h * (area.h / cache.height))
            .clamp(28.0, track.h)
            .min(track.h);
        let max_scroll = cache.height - area.h;
        let t = if max_scroll > 0.0 {
            (scroll / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let y = track.y + (track.h - thumb_h) * t;
        let thumb = Rect::new(track.x, y, track.w, thumb_h);
        app.preview.notebook.layout.scrollbar = Some((track, thumb));
        let color = if app.scrollbar_active(Scrollbar::Notebook) {
            p.scrollbar_active
        } else {
            p.scrollbar
        };
        frame.rect_clipped(thumb, 3.0, color, area);
    }
    app.preview.notebook.edit = editing;
    app.preview.notebook.kernel.queue = queued;
}

/// 绘制代码格里的行号和带高亮的源码行。
#[allow(clippy::too_many_arguments)]
fn draw_code_lines(
    frame: &mut Frame<'_>,
    p: &Palette,
    lines: &[CodeLine],
    text_left: f32,
    text_top: f32,
    text_w: f32,
    base: f32,
    clip: Rect,
    show_numbers: bool,
) {
    if lines.is_empty() || clip.h <= 0.0 || clip.w <= 0.0 {
        return;
    }
    let size = code_size(base);
    let line_h = code_line_h(base);
    let font = Font::mono(size);
    let m = frame.metrics(font);
    let lines_h = lines.len().max(1) as f32 * line_h;
    let lines_clip = Rect::new(text_left, text_top, text_w, lines_h).intersect(clip);
    if lines_clip.h <= 0.0 {
        return;
    }
    let digits = digits(lines.len());
    let cw = m.cell.max(1.0);
    let num_w = if show_numbers {
        digits as f32 * cw + 12.0
    } else {
        0.0
    };
    let code_x = text_left + num_w;
    if code_x >= lines_clip.right() {
        return;
    }
    let first = ((lines_clip.y - text_top) / line_h).floor().max(0.0) as usize;
    use std::fmt::Write as _;
    let mut number = String::new();
    for (i, line) in lines.iter().enumerate().skip(first) {
        let line_top = text_top + i as f32 * line_h;
        if line_top > lines_clip.bottom() {
            break;
        }
        if line_top + line_h < lines_clip.y {
            continue;
        }
        let baseline = line_top + (line_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        if show_numbers {
            number.clear();
            let _ = write!(number, "{:>digits$}", i + 1);
            // 等宽字体的每个数字宽度相同，行号右对齐到行号栏的右边缘。
            let nw = number.chars().count() as f32 * cw;
            frame.text(
                font,
                (text_left + digits as f32 * cw - nw, baseline),
                &number,
                p.text_dim,
                lines_clip,
            );
        }
        draw_tokens(frame, p, line, font, code_x, baseline, lines_clip);
    }
}

/// 绘制一行高亮后的代码：没有 token 覆盖的字符按普通文本着色，token 按类别着色。
fn draw_tokens(
    frame: &mut Frame<'_>,
    p: &Palette,
    line: &CodeLine,
    font: Font,
    x: f32,
    baseline: f32,
    clip: Rect,
) {
    let text = line.text.as_str();
    if text.is_empty() {
        return;
    }
    if line.tokens.is_empty() {
        frame.text(font, (x, baseline), text, p.syntax_text, clip);
        return;
    }
    // `token.start`/`token.end` 已在排版时换算成整行的字节偏移。
    // 用 `text_in` 按整行切片，同一行的多个着色段共用一次文字排版结果。
    let mut at = 0usize;
    let mut cx = x;
    for token in &line.tokens {
        let end = token.end.min(text.len());
        if end <= at {
            continue;
        }
        let start = token.start.min(end).max(at);
        if start > at {
            cx = frame.text_in(font, (cx, baseline), text, at..start, p.syntax_text, clip);
            if cx > clip.right() {
                return;
            }
        }
        cx = frame.text_in(
            font,
            (cx, baseline),
            text,
            start..end,
            p.token(token.kind),
            clip,
        );
        if cx > clip.right() {
            return;
        }
        at = end;
    }
    if at < text.len() {
        frame.text_in(
            font,
            (cx, baseline),
            text,
            at..text.len(),
            p.syntax_text,
            clip,
        );
    }
}

/// 绘制一条输出：正文按种类绘制，被截断时末尾画一行说明。
#[allow(clippy::too_many_arguments)]
fn draw_output(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    doc: DocumentId,
    cell: usize,
    output: usize,
    out: &LaidOutput,
    left: f32,
    top: f32,
    width: f32,
    base: f32,
    clip: Rect,
) {
    let pad_top = if out.error { 3.0 } else { 0.0 };
    if out.error {
        // 错误输出：淡红底加左侧红条，和普通输出明显区分。
        let bg = if p.dark {
            p.error.alpha(0.16)
        } else {
            p.error.alpha(0.07)
        };
        let box_rect = Rect::new(left - 4.0, top, width + 8.0, out.height);
        frame.rect_clipped(box_rect, 4.0, bg, clip);
        frame.rect_clipped(
            Rect::new(left - 4.0, top + 2.0, 2.0, (out.height - 4.0).max(2.0)),
            1.0,
            p.error,
            clip,
        );
    }
    let body_h =
        (out.height - note_extra(base, out.truncated) - if out.error { 6.0 } else { 0.0 }).max(0.0);
    let body_clip = Rect::new(left, top + pad_top, width, body_h).intersect(clip);
    if body_clip.w > 0.0 && body_clip.h > 0.0 {
        match &out.kind {
            OutputKind::Text(text) => {
                draw_styled_text(frame, p, text, left, top + pad_top, body_clip, base);
            }
            OutputKind::Prose(prose) => {
                draw_prose(
                    app,
                    frame,
                    p,
                    prose,
                    None,
                    left,
                    top + pad_top,
                    body_clip,
                    doc,
                    cell,
                    base,
                );
            }
            OutputKind::Json(text) => {
                draw_mono(
                    frame,
                    text,
                    left,
                    top + pad_top,
                    body_clip,
                    base,
                    p.text_muted,
                );
            }
            OutputKind::Image {
                picture,
                width: w,
                height: h,
            } => {
                draw_picture_output(
                    app,
                    frame,
                    doc,
                    cell,
                    output,
                    picture,
                    left,
                    top + pad_top,
                    *w,
                    *h,
                    body_clip,
                );
            }
        }
    }
    if out.truncated {
        let size = note_size(base);
        let line = note_line_h(base);
        let note_top = top + out.height - line;
        let note_clip = Rect::new(left, note_top, width, line).intersect(clip);
        if note_clip.w > 0.0 && note_clip.h > 0.0 {
            let m = frame.metrics(Font::ui(size));
            let baseline = note_top + (line - (m.ascent + m.descent)) / 2.0 + m.ascent;
            frame.text(
                Font::ui(size),
                (left, baseline),
                t!("preview-notebook-truncated"),
                p.text_dim,
                note_clip,
            );
        }
    }
}

/// 绘制带 ANSI 样式的文本输出。
fn draw_styled_text(
    frame: &mut Frame<'_>,
    p: &Palette,
    text: &StyledText,
    left: f32,
    top: f32,
    clip: Rect,
    base: f32,
) {
    let size = code_size(base);
    let line_h = code_line_h(base);
    let base_font = Font::mono(size);
    let m = frame.metrics(base_font);
    for (i, line) in text.lines.iter().enumerate() {
        let line_top = top + i as f32 * line_h;
        if line_top > clip.bottom() {
            break;
        }
        if line_top + line_h < clip.y {
            continue;
        }
        let baseline = line_top + (line_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        let mut x = left;
        for span in &line.spans {
            if x > clip.right() {
                break;
            }
            let mut font = base_font;
            if span.style.bold {
                font = font.bold();
            }
            if span.style.italic {
                font = font.italic();
            }
            let fg = span
                .style
                .fg
                .map_or(p.text, |color| ansi_color(color, p.dark));
            let fg = if span.style.dim {
                fg.alpha(fg.a * 0.65)
            } else {
                fg
            };
            let span_clip =
                Rect::new(x, line_top, (clip.right() - x).max(0.0), line_h).intersect(clip);
            if span_clip.w <= 0.0 {
                break;
            }
            if let Some(bg) = span.style.bg {
                let w = frame.measure(font, &span.text);
                frame.rect_clipped(
                    Rect::new(x, line_top, w, line_h),
                    0.0,
                    ansi_color(bg, p.dark),
                    span_clip,
                );
            }
            let end = frame.text(font, (x, baseline), &span.text, fg, span_clip);
            if span.style.underline {
                let w = (end - x).max(0.0);
                if w > 0.0 {
                    frame.rect_clipped(
                        Rect::new(x, (baseline + 1.5).round(), w, 1.0),
                        0.0,
                        fg,
                        span_clip,
                    );
                }
            }
            x = end;
        }
    }
}

/// 绘制等宽纯文本（JSON 输出、原始单元格）：按换行拆行，逐行裁剪。
#[allow(clippy::too_many_arguments)]
fn draw_mono(
    frame: &mut Frame<'_>,
    text: &str,
    left: f32,
    top: f32,
    clip: Rect,
    base: f32,
    color: Color,
) {
    if text.is_empty() {
        return;
    }
    let size = code_size(base);
    let line_h = code_line_h(base);
    let font = Font::mono(size);
    let m = frame.metrics(font);
    for (i, line) in text.split('\n').enumerate() {
        let line_top = top + i as f32 * line_h;
        if line_top > clip.bottom() {
            break;
        }
        if line_top + line_h < clip.y {
            continue;
        }
        let baseline = line_top + (line_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        let line = line.strip_suffix('\r').unwrap_or(line);
        frame.text(font, (left, baseline), line, color, clip);
    }
}

/// 绘制原始文本单元格（original / 未知类型）。
#[allow(clippy::too_many_arguments)]
fn draw_raw(
    frame: &mut Frame<'_>,
    p: &Palette,
    lines: &[String],
    left: f32,
    top: f32,
    width: f32,
    base: f32,
    clip: Rect,
) {
    let size = code_size(base);
    let line_h = code_line_h(base);
    let font = Font::mono(size);
    let m = frame.metrics(font);
    let area_clip = Rect::new(left, top, width, lines.len().max(1) as f32 * line_h).intersect(clip);
    if area_clip.h <= 0.0 {
        return;
    }
    let first = ((area_clip.y - top) / line_h).floor().max(0.0) as usize;
    for (i, line) in lines.iter().enumerate().skip(first) {
        let line_top = top + i as f32 * line_h;
        if line_top > area_clip.bottom() {
            break;
        }
        if line_top + line_h < area_clip.y {
            continue;
        }
        let baseline = line_top + (line_h - (m.ascent + m.descent)) / 2.0 + m.ascent;
        frame.text(font, (left, baseline), line, p.text, area_clip);
    }
}

/// 终端 256 色：索引色转成绘制颜色，0–15 按主题深浅取两组略有不同的基本色。
fn ansi_color(color: AnsiColor, dark: bool) -> Color {
    let rgb = |r: u8, g: u8, b: u8| Color {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    };
    match color {
        AnsiColor::Rgb(r, g, b) => rgb(r, g, b),
        AnsiColor::Indexed(n) if n < 16 => {
            let table: [u32; 16] = if dark {
                [
                    0x666666, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
                    0x8a8a8a, 0xff6b6b, 0x3fe39b, 0xffff66, 0x5aa9ff, 0xe88ce8, 0x4fd4e6, 0xffffff,
                ]
            } else {
                [
                    0x1c1c1c, 0xc91b1b, 0x177a17, 0x8a6d00, 0x1f4fd1, 0xa626a6, 0x0e7c86, 0x4a4a4a,
                    0x6b6b6b, 0xd93030, 0x1e9e1e, 0xa88700, 0x3b6ee8, 0xc43cc4, 0x1a98a3, 0x2e2e2e,
                ]
            };
            Color::hex(table[usize::from(n)])
        }
        AnsiColor::Indexed(n) if n < 232 => {
            let n = n - 16;
            let levels = [0u8, 95, 135, 175, 215, 255];
            let r = levels[usize::from(n / 36)];
            let g = levels[usize::from((n / 6) % 6)];
            let b = levels[usize::from(n % 6)];
            rgb(r, g, b)
        }
        AnsiColor::Indexed(n) => {
            let v = 8 + (n - 232) * 10;
            rgb(v, v, v)
        }
    }
}

/// 以 `(left, top)` 为这段内容的左上角绘制排版好的 Markdown。
///
/// `attachments` 为 `Some` 时是 Markdown 单元格的附件图片，`None` 时是 Markdown/HTML 输出
/// （其中的图片不可用）。`clip` 是这段内容的裁剪范围。
#[allow(clippy::too_many_arguments)]
fn draw_prose(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    prose: &Prose,
    attachments: Option<&HashMap<PathBuf, Arc<Picture>>>,
    left: f32,
    top: f32,
    clip: Rect,
    doc: DocumentId,
    cell: usize,
    base: f32,
) {
    let _ = base;
    for (bi, block) in prose.blocks.iter().enumerate() {
        let Some(&btop) = prose.tops.get(bi) else {
            continue;
        };
        let y0 = top + btop;
        if y0 > clip.bottom() {
            break;
        }
        if y0 + block.height < clip.y {
            continue;
        }
        let at = |r: &Rect| Rect::new(left + r.x, y0 + r.y, r.w, r.h);
        for item in &block.items {
            let (a, b) = item.span_y();
            if y0 + b < clip.y || y0 + a > clip.bottom() {
                continue;
            }
            match item {
                Item::Text {
                    x,
                    baseline,
                    text,
                    font,
                    color,
                    ..
                } => {
                    text.draw(frame, *font, (left + x, y0 + baseline), *color, clip);
                }
                Item::Fill {
                    rect,
                    color,
                    radius,
                } => {
                    let r = at(rect);
                    if *color == p.editor_bg {
                        frame.surface_clipped(r, *radius, *color, clip);
                    } else {
                        frame.rect_clipped(r, *radius, *color, clip);
                    }
                }
                Item::Corners { rect, color, radii } => {
                    frame.rect_clipped(at(rect), *radii, *color, clip);
                }
                Item::Image { rect, path, .. } => {
                    let Some(picture) = attachments.and_then(|map| map.get(path)) else {
                        continue;
                    };
                    let full = at(rect);
                    let visible = full.intersect(clip);
                    if visible.w <= 0.0 || visible.h <= 0.0 {
                        continue;
                    }
                    let name = path.to_string_lossy().into_owned();
                    draw_attachment_picture(app, frame, doc, cell, &name, picture, full, clip);
                }
                Item::Path {
                    strokes,
                    width,
                    color,
                    ..
                } => {
                    let moved: Vec<Stroke> = strokes
                        .iter()
                        .map(|&s| winc_typeset::shift(s, left, y0))
                        .collect();
                    frame.stroke(&moved, *width, *color, clip);
                }
                Item::Polygon { points, color, .. } => {
                    let moved: Vec<(f32, f32)> =
                        points.iter().map(|&(x, y)| (x + left, y + y0)).collect();
                    frame.polygon(&moved, *color, clip);
                }
                Item::Check { rect, checked, .. } => {
                    draw_check(frame, p, at(rect), *checked, clip);
                }
                Item::Link { .. } | Item::Spot { .. } | Item::Code { .. } | Item::Table { .. } => {}
            }
        }
    }
}

/// 绘制一张图片输出，按物理像素大小缓存渲染好的位图。
#[allow(clippy::too_many_arguments)]
fn draw_picture_output(
    app: &mut App,
    frame: &mut Frame<'_>,
    doc: DocumentId,
    cell: usize,
    output: usize,
    picture: &Arc<Picture>,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    clip: Rect,
) {
    let scale = frame.scale();
    let pw = ((width * scale).round() as u32).max(1);
    let ph = ((height * scale).round() as u32).max(1);
    let key = ImageKey::Output {
        doc,
        cell,
        output,
        width: pw,
        height: ph,
    };
    let pixels = match app.preview.notebook.images.get(&key) {
        Some(pixels) => Arc::clone(pixels),
        None => {
            let pixels = Arc::new(picture.render(pw, ph));
            cache_pixels(app, key, &pixels);
            pixels
        }
    };
    draw_pixels(frame, &pixels, (left, top), clip);
}

/// 绘制 Markdown 单元格里的一张附件图片，按物理像素大小缓存渲染好的位图。
#[allow(clippy::too_many_arguments)]
fn draw_attachment_picture(
    app: &mut App,
    frame: &mut Frame<'_>,
    doc: DocumentId,
    cell: usize,
    name: &str,
    picture: &Arc<Picture>,
    rect: Rect,
    clip: Rect,
) {
    let scale = frame.scale();
    let pw = ((rect.w * scale).round() as u32).max(1);
    let ph = ((rect.h * scale).round() as u32).max(1);
    let key = ImageKey::Attachment {
        doc,
        cell,
        name: name.to_owned(),
        width: pw,
        height: ph,
    };
    let pixels = match app.preview.notebook.images.get(&key) {
        Some(pixels) => Arc::clone(pixels),
        None => {
            let pixels = Arc::new(picture.render(pw, ph));
            cache_pixels(app, key, &pixels);
            pixels
        }
    };
    draw_pixels(frame, &pixels, (rect.x, rect.y), clip);
}

/// 把绘制好的位图放进缓存；超过总字节上限时先清空旧缓存再放入。
fn cache_pixels(app: &mut App, key: ImageKey, pixels: &Arc<Pixels>) {
    cache_pixels_in(
        &mut app.preview.notebook.images,
        key,
        pixels,
        MAX_IMAGE_CACHE_BYTES,
    );
}

fn cache_pixels_in(
    images: &mut HashMap<ImageKey, Arc<Pixels>>,
    key: ImageKey,
    pixels: &Arc<Pixels>,
    max_bytes: usize,
) {
    let new_bytes = pixels.rgba.len();
    if new_bytes > max_bytes {
        // Ảnh lớn hơn limit vẫn được vẽ bằng Arc cục bộ, nhưng không được đưa
        // vào cache làm vượt ngân sách bộ nhớ.
        images.clear();
        return;
    }
    let old_bytes = images.get(&key).map_or(0, |old| old.rgba.len());
    let cached = images
        .values()
        .map(|p| p.rgba.len())
        .sum::<usize>()
        .saturating_sub(old_bytes);
    if cached.saturating_add(new_bytes) > max_bytes {
        images.clear();
    }
    images.insert(key, Arc::clone(pixels));
}

/// 把缓存的像素画到 `(x, y)`（窗口坐标，逻辑像素）。
fn draw_pixels(frame: &mut Frame<'_>, pixels: &Pixels, (x, y): (f32, f32), clip: Rect) {
    if pixels.width == 0 || pixels.height == 0 {
        return;
    }
    frame.pixels((x, y), pixels.width, pixels.height, &pixels.rgba, clip);
}

/// 任务列表的勾选框：选中时填强调色并画对勾，未选中时只画一个细边框。
fn draw_check(frame: &mut Frame<'_>, p: &Palette, r: Rect, checked: bool, clip: Rect) {
    if checked {
        frame.rect_clipped(r, 3.0, p.accent, clip);
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let mark = [
            Stroke::Line(x + w * 0.26, y + h * 0.52, x + w * 0.43, y + h * 0.69),
            Stroke::Line(x + w * 0.43, y + h * 0.69, x + w * 0.75, y + h * 0.33),
        ];
        frame.stroke(&mark, 1.5, p.text_on_accent, clip);
    } else {
        frame.rect_clipped(r, 3.0, p.text_muted.alpha(0.6), clip);
        frame.surface_clipped(r.inset(1.0, 1.0), 2.0, p.editor_bg, clip);
    }
}

/// 沿 `rect` 内侧描一圈、圆角半径为 `radius` 的线段和圆弧：线宽 1 时恰好落在最外一圈像素上。
fn rounded_frame(rect: Rect, radius: f32) -> Vec<Stroke> {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (l, t) = (rect.x + 0.5, rect.y + 0.5);
    let (r, b) = (rect.right() - 0.5, rect.bottom() - 0.5);
    let k = radius.min((r - l) / 2.0).min((b - t) / 2.0).max(0.0);
    vec![
        Stroke::Line(l + k, t, r - k, t),
        Stroke::Line(r, t + k, r, b - k),
        Stroke::Line(r - k, b, l + k, b),
        Stroke::Line(l, b - k, l, t + k),
        Stroke::Arc(l + k, t + k, k, -PI, -FRAC_PI_2),
        Stroke::Arc(r - k, t + k, k, -FRAC_PI_2, 0.0),
        Stroke::Arc(r - k, b - k, k, 0.0, FRAC_PI_2),
        Stroke::Arc(l + k, b - k, k, FRAC_PI_2, PI),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(output: usize) -> ImageKey {
        ImageKey::Output {
            doc: DocumentId(1),
            cell: 0,
            output,
            width: 1,
            height: 1,
        }
    }

    fn pixels(bytes: usize) -> Arc<Pixels> {
        Arc::new(Pixels {
            width: 1,
            height: 1,
            rgba: vec![0; bytes],
        })
    }

    #[test]
    fn image_cache_replacement_keeps_unrelated_entries() {
        let mut images = HashMap::new();
        let first = key(0);
        let second = key(1);
        cache_pixels_in(&mut images, first.clone(), &pixels(10), 20);
        cache_pixels_in(&mut images, second.clone(), &pixels(5), 20);
        cache_pixels_in(&mut images, first.clone(), &pixels(10), 20);
        assert_eq!(images.len(), 2);
        assert_eq!(images.values().map(|p| p.rgba.len()).sum::<usize>(), 15);
    }

    #[test]
    fn image_cache_rejects_oversized_pixels() {
        let mut images = HashMap::new();
        cache_pixels_in(&mut images, key(0), &pixels(4), 8);
        cache_pixels_in(&mut images, key(1), &pixels(12), 8);
        assert!(images.is_empty());
    }

    #[test]
    fn execution_label_spaces_button_and_run_icon_uses_button() {
        let layout = execution_label_layout(25.0, 0.0, 50.0, 30.0, 18.0, 10.0, 3.0);
        assert!((layout.start - 16.0).abs() < 0.01);
        assert!((layout.baseline - 44.5).abs() < 0.01);
        // Đáy nút là 30, đỉnh chữ cách ít nhất 4 px thay vì gần như chạm nhau.
        assert!(layout.baseline - 10.0 - 30.0 >= 4.0);
        assert_eq!(run_button_icon(false, true, false), RunButtonIcon::Check);
        assert_eq!(run_button_icon(true, false, false), RunButtonIcon::Close);
        assert_eq!(run_button_icon(false, false, false), RunButtonIcon::Play);
        assert_eq!(run_button_icon(false, true, true), RunButtonIcon::Play);
        assert_eq!(run_button_icon(true, false, true), RunButtonIcon::Play);
    }
}
