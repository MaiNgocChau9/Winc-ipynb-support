//! 笔记本预览：`.ipynb` 在后台线程解析成 [`winc_notebook::Notebook`]，解析好后显示。
//!
//! 与表格相同，只处理当前标签；不在屏幕上的标签释放解析好的笔记本（见
//! `release_hidden_pictures`）。排版在 `view::preview::notebook` 中进行，排版结果缓存在
//! [`NotebookPreview::cache`] 中。
//!
//! 视图里的单元格可以直接编辑（点击进入，`Esc` 结束），修改按 nbformat 写回文档的文字，
//! 因此「保存」照常保存整个笔记本；代码格用选定的 Python 解释器启动内核（见 [`kernel`]）
//! 执行，结果写回对应单元格的输出。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{Arc, mpsc};

use cpui_render::Rect;
use winit::event::MouseButton;
use winit::keyboard::{Key, NamedKey};

use winc_core::transform::Case;
use winc_editor::{Command, DocumentId, PreviewKind};
use winc_i18n::t;
use winc_keymap::Lookup;
use winc_notebook::{Cell, CellKind, Limits, Notebook, Output, Rendered, StyledText};
use winc_preview::image::{Picture, Pixels};
use winc_syntax::Token;
use winc_typeset::{LaidBlock, Memo};

use crate::app::input::keyboard::EditorKey;
use crate::app::terminal::python::found::{self, Places};
use crate::app::workspace::picker::home_dir;
use crate::app::{App, Focus, ScrollTarget, UserEvent};
use edit::{CellEdit, ColumnStep};
use find::NotebookFind;
use kernel::{KernelClient, KernelEvent, Runtime};

pub(crate) mod edit;
pub(crate) mod find;
pub(crate) mod kernel;

/// 后台解析好的笔记本：文档、解析依据的文档版本号、解析结果。
type Done = (DocumentId, u64, Result<Notebook, String>);

/// 内核的工作目录：笔记本所在目录（与 Jupyter/Zed 一致，相对路径按笔记本所在目录解析），
/// 只打开了未知路径时才退回工作区根目录。
fn kernel_working_dir(root: Option<PathBuf>, notebook_dir: Option<PathBuf>) -> Option<PathBuf> {
    notebook_dir.or(root)
}

/// 项目的根目录：工作区根目录，或从笔记本目录向上找到的项目根目录，否则是笔记本目录。
/// 用于创建 `.venv`，不用于内核运行目录。
fn project_root(root: Option<PathBuf>, notebook_dir: Option<PathBuf>) -> Option<PathBuf> {
    if let (Some(root), Some(dir)) = (&root, &notebook_dir)
        && dir.starts_with(root)
    {
        return Some(root.clone());
    }
    if let Some(dir) = &notebook_dir {
        for ancestor in dir.ancestors() {
            if ancestor.join(".git").exists()
                || ancestor.join("pyproject.toml").is_file()
                || ancestor.join("requirements.txt").is_file()
            {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    notebook_dir.or(root)
}

/// 正在执行的单元格保留的流输出字符数上限。
const STREAM_LIMIT: usize = 200_000;

/// 运行一个 Python 命令并等待结束；失败时从标准错误输出里取最后一行作为原因。
fn run_python(python: &Path, args: &[&str], cwd: &Path) -> Result<(), String> {
    let mut command = ProcessCommand::new(python);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command
        .output()
        .map_err(|error| format!("{}: {error}", python.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let detail = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("command failed");
    Err(detail.trim().to_owned())
}

/// 用 `python` 在 `base_dir` 中创建或复用 `.venv`，安装 `ipykernel`、`jupyter_client`，再安装
/// `requirements.txt` 中的依赖（没有该文件时安装常用训练库）。返回虚拟环境解释器的路径。
fn create_venv(python: &Path, base_dir: &Path, env_dir: &Path) -> Result<PathBuf, String> {
    if !env_dir.join("pyvenv.cfg").is_file() {
        let env_arg = env_dir.to_string_lossy().into_owned();
        run_python(python, &["-m", "venv", &env_arg], base_dir)?;
    }
    let venv_python = if cfg!(windows) {
        env_dir.join("Scripts").join("python.exe")
    } else {
        env_dir.join("bin").join("python")
    };
    if !venv_python.is_file() {
        return Err(format!("{} not found", venv_python.display()));
    }
    run_python(
        &venv_python,
        &["-m", "pip", "install", "--upgrade", "pip"],
        base_dir,
    )?;
    run_python(
        &venv_python,
        &["-m", "pip", "install", "ipykernel", "jupyter_client"],
        base_dir,
    )?;
    let requirements = base_dir.join("requirements.txt");
    if requirements.is_file() {
        let arg = requirements.to_string_lossy().into_owned();
        run_python(
            &venv_python,
            &["-m", "pip", "install", "-r", &arg],
            base_dir,
        )?;
    } else {
        run_python(
            &venv_python,
            &[
                "-m",
                "pip",
                "install",
                "numpy",
                "pandas",
                "scikit-learn",
                "matplotlib",
            ],
            base_dir,
        )?;
    }
    Ok(venv_python)
}

/// 笔记本的后台解析任务状态。
pub(crate) struct NotebookJobs {
    sender: mpsc::Sender<Done>,
    receiver: mpsc::Receiver<Done>,
    /// 已提交后台、尚未返回的任务，键为（文档，文档版本号）。
    pending: std::collections::HashSet<(DocumentId, u64)>,
}

impl Default for NotebookJobs {
    fn default() -> Self {
        Self::new()
    }
}

impl NotebookJobs {
    /// 创建一组通道与空的任务记录。
    pub(crate) fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            sender,
            receiver,
            pending: std::collections::HashSet::new(),
        }
    }
}

/// 绘制笔记本时留给输入处理的几何。
#[derive(Debug, Default, Clone)]
pub(crate) struct NotebookLayout {
    /// 笔记本所在的区域：编辑区，或分栏时的右边。
    pub(crate) area: Rect,
    /// 工具栏下方的单元格区域。
    pub(crate) content: Rect,
    /// 最大的竖直滚动距离（逻辑像素）。
    pub(crate) max_scroll: f64,
    /// 右侧细滚动条的轨道和滑块区域；内容不需要滚动时为 `None`。
    pub(crate) scrollbar: Option<(Rect, Rect)>,
    /// 当前画面里被裁剪的输出区滚动条（正文区、轨道、滑块与最大滚动量）。
    pub(crate) output_scrolls: Vec<OutputScrollBar>,
    /// 顶部工具栏中的按钮区域。
    pub(crate) buttons: Vec<(Rect, NotebookButton)>,
    /// 各单元格可点击的区域，按绘制顺序。
    pub(crate) cells: Vec<CellSlot>,
    /// 内核选择列表中各行的区域与序号。
    pub(crate) runtimes: Vec<(Rect, usize)>,
    /// 内核选择列表的外框；列表没有打开时为 `None`。
    pub(crate) picker: Option<Rect>,
    /// 状态栏左侧内核按钮的区域；用来在上面展开选择列表。
    pub(crate) kernel_button: Option<Rect>,
    /// 当前展开的输出菜单所依附的三点按钮区域。
    pub(crate) menu_anchor: Option<Rect>,
    /// 各按钮的悬停提示：区域、文字和稳定的按钮 ID。
    pub(crate) tips: Vec<(Rect, String, NotebookButton)>,
    /// 代码（等宽）文字的字宽和行高，点击时按它算行列。
    pub(crate) cell_width: f32,
    pub(crate) line_height: f32,
}

/// 被裁剪的输出区（紧凑高度）的滚动条几何。
#[derive(Debug, Clone, Copy)]
pub(crate) struct OutputScrollBar {
    pub(crate) cell: usize,
    /// 输出正文的可见区域，滚轮在这里时滚动该输出。
    pub(crate) body: Rect,
    /// 滚动条轨道（绘制与命中用）。
    pub(crate) track: Rect,
    /// 滑块当前区域。
    pub(crate) thumb: Rect,
    /// 最大滚动量（逻辑像素）。
    pub(crate) max_scroll: f32,
}

/// 顶部/右侧/状态栏和单元格上的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotebookButton {
    /// 运行全部单元格。
    RunAll,
    /// 重启内核。
    Restart,
    /// 中断正在执行的内核。
    Interrupt,
    /// 清空所有输出。
    ClearOutputs,
    /// 折叠或展开所有输出。
    ToggleAllOutputs,
    /// 在项目根目录创建 `.venv` 并安装内核与依赖。
    CreateVenv,
    /// 把第 `n` 格上移一格。
    MoveUp(usize),
    /// 把第 `n` 格下移一格。
    MoveDown(usize),
    /// 在第 `n` 格下方插入 Markdown 单元格。
    AddMarkdown(usize),
    /// 在第 `n` 格下方插入代码单元格。
    AddCode(usize),
    /// 删除第 `n` 格。
    Delete(usize),
    /// 运行第 `n` 格。
    Run(usize),
    /// 折叠或展开第 `n` 格的输出。
    ToggleOutput(usize),
    /// 打开或关闭第 `n` 格的输出菜单。
    OutputMenu(usize),
    /// 输出菜单：切换紧凑/完整显示。
    OutputCompact(usize),
    /// 输出菜单：清空这一格的输出。
    OutputClear(usize),
}

/// 一个可点击的单元格：卡片、文字区和里面的行数。
#[derive(Debug, Clone, Copy)]
pub(crate) struct CellSlot {
    /// 单元格序号。
    pub(crate) cell: usize,
    /// 卡片。
    pub(crate) card: Rect,
    /// 整行区域：卡片加上左右两侧的空白，用于点击选中单元格。右侧操作栏不算在内。
    pub(crate) row: Rect,
    /// 源码文字区的左上角（窗口坐标，逻辑像素）。
    pub(crate) text: (f32, f32),
    /// 源码行数。
    pub(crate) lines: usize,
    /// 是否是可以编辑源码的单元格（代码、Markdown、原始文本）。
    pub(crate) editable: bool,
}

/// 当前窗格的笔记本预览状态：滚动位置、输入几何、排版缓存和图片缓存。
pub(crate) struct NotebookPreview {
    /// 这个状态属于哪个文档；当前标签换了时清空。
    pub(crate) doc: Option<DocumentId>,
    /// 竖直滚动位置（逻辑像素）。
    pub(crate) scroll: f64,
    /// 绘制时写入的几何。
    pub(crate) layout: NotebookLayout,
    /// 排好版的各单元格；宽度、字号、配色或文档换了时重建。
    pub(crate) cache: Option<NotebookCache>,
    /// 按显示大小绘制好的图片（位图输出、SVG 输出和 Markdown 附件），键为
    /// [`ImageKey`]。
    pub(crate) images: HashMap<ImageKey, Arc<Pixels>>,
    /// 排版缓存，供 Markdown 单元格和输出里的 Markdown 排版复用。
    pub(crate) memo: Memo,
    /// 每个单元格已渲染的输出（按原始输出判断是否还能复用）。
    pub(crate) outputs: Vec<Option<Vec<CachedOutput>>>,
    /// 正在就地编辑的单元格；没有时为 `None`。
    pub(crate) edit: Option<CellEdit>,
    /// 键盘操作（运行、插入、删除）针对的单元格。
    pub(crate) focus: Option<usize>,
    /// 命令模式下选中的单元格（已排序、去重，包含 `focus`）。
    pub(crate) selected: Vec<usize>,
    /// `Shift+↑/↓` 扩展选区时的起点。
    pub(crate) selection_anchor: Option<usize>,
    /// 命令模式里等待第二个键（如 `dd`）以及等待开始的时间。
    pub(crate) pending_cell_key: Option<(char, std::time::Instant)>,
    /// 笔记本内部复制的单元格（保留类型、源码与元数据）。
    pub(crate) cell_clipboard: Vec<Cell>,
    /// 不显示行号的单元格。
    pub(crate) hidden_line_numbers: std::collections::HashSet<usize>,
    /// 执行代码用的内核。
    pub(crate) kernel: KernelSession,
    /// 正在执行的单元格的输出或状态变化时递增，使排版缓存重建。
    /// 也用于 source edit，因此不能直接作为图片 invalidate 的版本。
    pub(crate) live_version: u64,
    /// 仅当 kernel/output 或 notebook 重写可能改变输出时递增。
    pub(crate) output_version: u64,
    /// images/output_scroll 已按此 output_version invalidate。
    pub(crate) images_output_version: u64,
    /// 输出被折叠的单元格。
    pub(crate) outputs_collapsed: std::collections::HashSet<usize>,
    /// 输出显示为完整内容（不做紧凑高度限制）的单元格。
    pub(crate) outputs_expanded: std::collections::HashSet<usize>,
    /// 每个裁剪输出区当前的滚动位置（逻辑像素）。
    pub(crate) output_scroll: HashMap<usize, f32>,
    /// 正在拖动哪个单元格的输出滚动条；没有拖动时为 `None`。
    pub(crate) output_drag_cell: Option<usize>,
    /// 打开的单元格输出菜单。
    pub(crate) output_menu: Option<usize>,
    /// 点击后暂时不显示工具提示，直到鼠标再次移动。
    pub(crate) tip_hidden: bool,
    /// 笔记本查找（`Ctrl+F`/`Ctrl+H`）的状态。
    pub(crate) find: NotebookFind,
}

impl Default for NotebookPreview {
    fn default() -> Self {
        Self {
            doc: None,
            scroll: 0.0,
            layout: NotebookLayout::default(),
            cache: None,
            images: HashMap::new(),
            memo: Memo::default(),
            outputs: Vec::new(),
            edit: None,
            focus: None,
            selected: Vec::new(),
            selection_anchor: None,
            pending_cell_key: None,
            cell_clipboard: Vec::new(),
            hidden_line_numbers: std::collections::HashSet::new(),
            kernel: KernelSession::default(),
            live_version: 0,
            output_version: 0,
            images_output_version: 0,
            outputs_collapsed: std::collections::HashSet::new(),
            outputs_expanded: std::collections::HashSet::new(),
            output_scroll: HashMap::new(),
            output_drag_cell: None,
            output_menu: None,
            tip_hidden: false,
            find: NotebookFind::default(),
        }
    }
}

/// 内核的状态。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum KernelStatus {
    /// 还没启动。
    #[default]
    Off,
    /// 正在启动。
    Starting,
    /// 可以执行。
    Ready,
    /// 启动或通信失败，值是原因。
    Failed(String),
}

/// 一格正在执行：收集到的输出和序号。
pub(crate) struct RunningCell {
    /// 单元格序号。
    pub(crate) cell: usize,
    /// 请求编号。
    pub(crate) id: u64,
    /// 已经收到的输出。
    pub(crate) outputs: Vec<Output>,
    /// 已执行完的序号（`done` 时写入单元格）。
    pub(crate) count: Option<i64>,
}

/// 笔记本执行代码用的内核：连接、状态、正在执行的格和排队的格。
pub(crate) struct KernelSession {
    /// 与内核进程的连接。
    pub(crate) client: Option<KernelClient>,
    /// 状态。
    pub(crate) status: KernelStatus,
    /// 用户为这个笔记本选的内核；`None` 时按项目选择的解释器或找到的第一个。
    pub(crate) runtime: Option<Runtime>,
    /// 正在执行的格。
    pub(crate) running: Option<RunningCell>,
    /// 排队等待执行的格。
    pub(crate) queue: VecDeque<usize>,
    /// 找到的本机 Python 解释器；第一次打开选择列表或运行时查找。
    pub(crate) runtimes: Vec<Runtime>,
    /// 是否已经查找过解释器。
    pub(crate) discovered: bool,
    /// 选择列表打开时选中的行。
    pub(crate) picker: Option<usize>,
    /// 是否正在后台创建 `.venv`。
    pub(crate) venv_running: bool,
    /// 后台创建 `.venv` 的结果（成功时是虚拟环境解释器的路径）。
    venv_result: Option<mpsc::Receiver<Result<PathBuf, String>>>,
}

impl Default for KernelSession {
    fn default() -> Self {
        Self {
            client: None,
            status: KernelStatus::Off,
            runtime: None,
            running: None,
            queue: VecDeque::new(),
            runtimes: Vec::new(),
            discovered: false,
            picker: None,
            venv_running: false,
            venv_result: None,
        }
    }
}

impl Drop for KernelSession {
    fn drop(&mut self) {
        if let Some(client) = &mut self.client {
            client.shutdown();
        }
    }
}

/// 缓存的一条输出：原始输出、渲染结果和已解码的图片（若有）。
///
/// 宽度或排版变化重建缓存时，如果原始输出没变，就直接复用 [`Rendered`] 和图片，
/// 不再重新解析 HTML、SVG 或位图。
pub(crate) struct CachedOutput {
    pub(crate) output: Output,
    pub(crate) rendered: Rendered,
    pub(crate) picture: Option<Arc<Picture>>,
}

/// 排好版的一整份笔记本。
pub(crate) struct NotebookCache {
    /// 排版依据的文档。
    pub(crate) doc: DocumentId,
    /// 排版依据的解析结果（按 `Arc` 指针判断是否仍是同一份）。
    pub(crate) notebook: Arc<Notebook>,
    /// 排版时的可用宽度（逻辑像素）与正文字号（逻辑像素）。
    pub(crate) width: f32,
    pub(crate) base: f32,
    /// 配色与深色主题的哈希；变化时重建。
    pub(crate) style: u64,
    /// 排版时正在编辑的单元格；变化时重建（Markdown 格显示原文）。
    pub(crate) edit_cell: Option<usize>,
    /// 排版时内核输出变化的版本号；变化时重建。
    pub(crate) live_version: u64,
    /// 排版时正在运行的单元格（其输出可能变化）。
    pub(crate) running_cell: Option<usize>,
    /// 排版时界面状态（输出折叠/完整显示）的哈希。
    pub(crate) ui: u64,
    /// 各单元格，按笔记本顺序。
    pub(crate) cells: Vec<LaidCell>,
    /// 全部内容的高度（逻辑像素），含上下留白。
    pub(crate) height: f32,
    /// 单元格内容区的左边缘与宽度（窗口坐标由绘制时加上区域左上角）。
    pub(crate) content_left: f32,
    pub(crate) content_width: f32,
    /// 卡片左侧执行按钮列的宽度。
    pub(crate) gutter: f32,
}

/// 一个排好版的单元格。
pub(crate) struct LaidCell {
    /// 单元格卡片的上边缘（相对内容顶部的纵坐标，逻辑像素）。
    pub(crate) top: f32,
    /// 卡片的高度（逻辑像素）。
    pub(crate) height: f32,
    /// 单元格内容。
    pub(crate) content: CellContent,
    /// 是否在元数据里标为折叠（只显示首行）。
    pub(crate) collapsed: bool,
    /// 代码格是否有错误输出（用于红色标记）。
    pub(crate) error: bool,
}

/// 单元格的内容。
pub(crate) enum CellContent {
    /// Markdown 单元格：排版好的块和各自的附件图片。
    Prose {
        prose: Prose,
        /// 附件：合成路径 → 已解码的图片。
        attachments: HashMap<std::path::PathBuf, Arc<Picture>>,
    },
    /// 代码单元格：高亮后的源码行和输出。
    Code {
        lines: Vec<CodeLine>,
        outputs: Vec<LaidOutput>,
        /// 输出是否被折叠，只留一行标题。
        outputs_hidden: bool,
        /// 输出区的可见高度（含内边距，不含上面的分隔线）。
        outputs_height: f32,
        /// 输出区是否因紧凑高度限制被裁剪。
        outputs_clipped: bool,
    },
    /// 原始单元格：按等宽文本逐行显示。
    Raw(Vec<String>),
    /// 空单元格（没有内容）。
    Empty,
}

/// 排好版的一段 Markdown（Markdown 单元格或 Markdown/HTML 输出）。
pub(crate) struct Prose {
    pub(crate) blocks: Vec<LaidBlock>,
    /// 各块的上边缘（相对这段内容的顶部，逻辑像素）。
    pub(crate) tops: Vec<f32>,
    /// 这段内容的高度（逻辑像素）。
    pub(crate) height: f32,
}

/// 高亮后的一行代码。
pub(crate) struct CodeLine {
    pub(crate) text: String,
    pub(crate) tokens: Vec<Token>,
}

/// 排好版的一条输出。
pub(crate) struct LaidOutput {
    /// 输出在原 cell 中的序号（先于过滤空输出）。
    pub(crate) source_index: usize,
    /// 高度（逻辑像素）。
    pub(crate) height: f32,
    /// 文本或图片是否因超过上限被截断。
    pub(crate) truncated: bool,
    /// 输出内容。
    pub(crate) kind: OutputKind,
    /// 这条输出是不是错误输出。
    pub(crate) error: bool,
}

/// 输出内容的种类。
pub(crate) enum OutputKind {
    /// 带 ANSI 样式的文本（流输出、错误回溯、纯文本）。
    Text(StyledText),
    /// 排版好的 Markdown（`text/markdown`、`text/html` 转成的 Markdown）。
    Prose(Prose),
    /// 格式化好的 JSON 或未知输出，按等宽文本显示。
    Json(String),
    /// 图片（位图或 SVG），按逻辑大小显示。
    Image {
        picture: Arc<Picture>,
        /// 显示宽度与高度（逻辑像素）。
        width: f32,
        height: f32,
    },
}

/// 图片缓存的键：文档、来源（输出或附件）、单元格、输出序号或附件名、像素大小。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ImageKey {
    /// 代码格的一条图片输出。
    Output {
        doc: DocumentId,
        cell: usize,
        output: usize,
        width: u32,
        height: u32,
    },
    /// Markdown 单元格中的一张附件图片。
    Attachment {
        doc: DocumentId,
        cell: usize,
        name: String,
        width: u32,
        height: u32,
    },
}

impl App {
    /// 当前标签的笔记本需要解析时，提交后台任务；每次绘制前调用。
    ///
    /// 读文档当前的文字，包含未保存的修改。同一文档同时只解析一版：上一版回来以后直接解析
    /// 最新的，中间的版本跳过。
    pub(crate) fn advance_notebooks(&mut self) {
        let Some(id) = self.editor.active().map(|doc| doc.id) else {
            return;
        };
        if self.preview.notebook.doc != Some(id) {
            // 正在编辑的单元格属于旧标签：先把文字写回旧文档，再换到新标签。
            if let Some(edit) = self.preview.notebook.edit.take()
                && let Some(old) = self.preview.notebook.doc
            {
                self.apply_notebook_source_to_doc(old, edit.cell, &edit.text);
            }
            self.preview.notebook = NotebookPreview {
                doc: Some(id),
                ..NotebookPreview::default()
            };
        }
        let Some(doc) = self.editor.active() else {
            return;
        };
        if doc.preview_kind() != Some(PreviewKind::Notebook) || doc.notebook.is_none() {
            return;
        }
        let Some(revision) = doc.notebook_to_load() else {
            return;
        };
        if self
            .preview
            .notebooks
            .pending
            .iter()
            .any(|&(pending, _)| pending == id)
        {
            return;
        }
        let Some(rope) = doc.text().rope() else {
            return;
        };
        // 文本在后台线程上取出，理由同表格预览。
        let rope = rope.clone();
        self.preview.notebooks.pending.insert((id, revision));
        let (sender, proxy) = (
            self.preview.notebooks.sender.clone(),
            self.link.proxy.clone(),
        );
        winc_editor::background::spawn(move || {
            let text = rope.to_string();
            let result = winc_notebook::parse_notebook(&text, &Limits::default())
                .map_err(|error| error.to_string());
            if sender.send((id, revision, result)).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::ImageReady);
            }
        });
    }

    /// 等当前标签的笔记本解析好，按正常路径收下（测试用）。
    #[cfg(test)]
    pub(crate) fn wait_for_notebooks(&mut self) {
        let wait = std::time::Duration::from_secs(10);
        loop {
            self.advance_notebooks();
            if self.preview.notebooks.pending.is_empty() {
                break;
            }
            let done = self
                .preview
                .notebooks
                .receiver
                .recv_timeout(wait)
                .expect("笔记本一直没解析好");
            // 放回通道，按正常路径收下。
            let _ = self.preview.notebooks.sender.send(done);
            self.poll_notebooks();
        }
        crate::app::snapshot::paint(self);
    }

    /// 接收后台解析好的笔记本，放入对应的文档；同时收取内核事件。
    pub(crate) fn poll_notebooks(&mut self) {
        while let Ok((id, revision, result)) = self.preview.notebooks.receiver.try_recv() {
            self.preview.notebooks.pending.remove(&(id, revision));
            let doc = self.editor.documents.iter_mut().find(|d| d.id == id);
            if doc.is_some_and(|d| d.set_notebook(revision, result)) {
                self.request_redraw();
            }
        }
        self.poll_venv();
        self.poll_kernel();
    }

    /// 收取后台创建 `.venv` 的结果：成功后重新查找解释器并选中它。
    fn poll_venv(&mut self) {
        let result = {
            let Some(receiver) = self.preview.notebook.kernel.venv_result.as_ref() else {
                return;
            };
            match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err("background task stopped".to_owned()),
            }
        };
        self.preview.notebook.kernel.venv_result = None;
        self.preview.notebook.kernel.venv_running = false;
        match result {
            Ok(python) => {
                self.preview.notebook.kernel.discovered = false;
                self.notebook_discover_runtimes();
                if let Some(index) = self
                    .preview
                    .notebook
                    .kernel
                    .runtimes
                    .iter()
                    .position(|runtime| runtime.python == python)
                {
                    self.notebook_pick_runtime(index);
                } else {
                    let interpreter = found::describe(&python, cfg!(windows));
                    let detail = match interpreter.env.root() {
                        Some(root) => root.display().to_string(),
                        None => "system".to_owned(),
                    };
                    self.preview.notebook.kernel.runtime = Some(Runtime::new(
                        interpreter.python,
                        interpreter.version.as_deref(),
                        detail,
                    ));
                    self.notebook_ensure_kernel();
                }
                self.notebook_bump_output_version();
                self.flash(t!("preview-notebook-venv-created"));
            }
            Err(reason) => {
                self.flash(t!("preview-notebook-venv-failed", reason = reason));
            }
        }
        self.request_redraw();
    }

    /// 在项目根目录后台创建 `.venv`：用选中的（或系统的）Python 建环境，安装 ipykernel 和依赖。
    fn notebook_create_venv(&mut self) {
        if self.preview.notebook.kernel.venv_running {
            return;
        }
        self.notebook_discover_runtimes();
        let selected = self.preview.notebook.kernel.runtime.clone();
        let base = selected
            .as_ref()
            .filter(|runtime| runtime.detail == "system")
            .cloned()
            .or_else(|| {
                self.preview
                    .notebook
                    .kernel
                    .runtimes
                    .iter()
                    .find(|runtime| runtime.detail == "system")
                    .cloned()
            })
            .or(selected)
            .or_else(|| self.preview.notebook.kernel.runtimes.first().cloned());
        let Some(base) = base else {
            self.flash(t!("preview-notebook-no-runtime"));
            return;
        };
        let notebook_dir = self
            .editor
            .active()
            .and_then(|doc| doc.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let root = self.editor.root().map(Path::to_path_buf);
        let Some(base_dir) = project_root(root, notebook_dir) else {
            self.flash(t!("preview-notebook-venv-no-folder"));
            return;
        };
        let env_dir = base_dir.join(".venv");
        self.preview.notebook.kernel.picker = None;
        self.preview.notebook.kernel.venv_running = true;
        let (sender, receiver) = mpsc::channel();
        self.preview.notebook.kernel.venv_result = Some(receiver);
        let proxy = self.link.proxy.clone();
        let python = base.python;
        winc_editor::background::spawn(move || {
            let result = create_venv(&python, &base_dir, &env_dir);
            let _ = sender.send(result);
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(UserEvent::ImageReady);
            }
        });
        self.flash(t!("preview-notebook-creating-venv"));
        self.request_redraw();
    }

    /// 当前标签是否显示着排好版的笔记本，且 (`x`, `y`) 在笔记本上（编辑区，或分栏时的右边）。
    pub(crate) fn notebook_at(&self, x: f32, y: f32) -> bool {
        let shown = self.editor.active().is_some_and(|d| {
            d.preview_kind() == Some(PreviewKind::Notebook)
                && d.notebook.as_ref().is_some_and(|v| v.notebook().is_some())
        });
        shown && self.preview.notebook.layout.area.contains(x, y)
    }

    /// 是否正在拖动 `cell` 的裁剪输出滚动条。
    pub(crate) fn notebook_output_dragging(&self, cell: usize) -> bool {
        self.preview.notebook.output_drag_cell == Some(cell)
            && matches!(
                self.pointer.drag,
                crate::app::Drag::Scrollbar {
                    bar: winc_layout::Scrollbar::NotebookOutput,
                    ..
                }
            )
    }

    /// 当前标签显示笔记本时，(`x`, `y`) 是否位于可以编辑的单元格文字上（或正在编辑的格子里）。
    pub(crate) fn notebook_editable_at(&self, x: f32, y: f32) -> bool {
        if !self.notebook_at(x, y) {
            return false;
        }
        let layout = &self.preview.notebook.layout;
        if let Some(edit) = &self.preview.notebook.edit
            && layout
                .cells
                .iter()
                .any(|slot| slot.cell == edit.cell && slot.card.contains(x, y))
        {
            return true;
        }
        let line_h = layout.line_height.max(1.0);
        let Some(cache) = self.preview.notebook.cache.as_ref() else {
            return false;
        };
        let editing = self.preview.notebook.edit.as_ref().map(|edit| edit.cell);
        layout.cells.iter().any(|slot| {
            if !slot.editable || !slot.card.contains(x, y) {
                return false;
            }
            if editing == Some(slot.cell) {
                return true;
            }
            // Markdown 单元格只有进入编辑后才显示文字光标，其余只需箭头。
            matches!(
                cache.cells.get(slot.cell).map(|cell| &cell.content),
                Some(CellContent::Code { .. } | CellContent::Raw(_))
            ) && y >= slot.text.1
                && y <= slot.text.1 + slot.lines as f32 * line_h
        })
    }

    /// 按滚轮位移滚动当前标签的笔记本；鼠标在裁剪的输出区上时先滚该输出。
    pub(crate) fn scroll_notebook(&mut self, dx: f32, dy: f32) {
        let delta = if dx.abs() > dy.abs() { dx } else { dy };
        let (mx, my) = self.pointer.mouse;
        let target = self
            .preview
            .notebook
            .layout
            .output_scrolls
            .iter()
            .find(|bar| {
                bar.body.contains(mx, my)
                    || (mx >= bar.track.x - 4.0
                        && mx <= bar.track.right() + 4.0
                        && my >= bar.track.y
                        && my <= bar.track.bottom())
            })
            .map(|bar| (bar.cell, bar.max_scroll));
        let mut remaining = delta;
        if let Some((cell, max)) = target {
            let cur = self
                .preview
                .notebook
                .output_scroll
                .get(&cell)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, max);
            let next = (cur - remaining).clamp(0.0, max);
            // output 滚到两端后，把没有用完的 delta 交给整个笔记本。
            if (next - cur).abs() > 0.01 {
                self.preview.notebook.output_scroll.insert(cell, next);
                remaining -= cur - next;
            }
            if remaining.abs() <= 0.01 {
                self.request_redraw();
                return;
            }
        }
        let max = self.preview.notebook.layout.max_scroll;
        self.preview.notebook.scroll =
            (self.preview.notebook.scroll - f64::from(remaining)).clamp(0.0, max);
        self.request_redraw();
    }

    /// 当前标签里解析好的笔记本。
    fn active_notebook(&self) -> Option<Arc<Notebook>> {
        let doc = self.editor.active()?;
        doc.notebook
            .as_ref()
            .and_then(|view| view.notebook())
            .cloned()
    }

    /// 记录 kernel/output 或 notebook 重写，同时刷新排版和图片 invalidate 版本。
    fn notebook_bump_output_version(&mut self) {
        self.preview.notebook.live_version = self.preview.notebook.live_version.wrapping_add(1);
        self.preview.notebook.output_version = self.preview.notebook.output_version.wrapping_add(1);
    }

    /// 把修改后的笔记本 `notebook` 写回当前文档的文字（撤销历史里记一次整体替换）。
    fn rewrite_notebook(&mut self, notebook: Notebook) -> bool {
        let Some(doc) = self.editor.active_mut() else {
            return false;
        };
        if !doc.rewrite_notebook(notebook) {
            return false;
        }
        self.notebook_bump_output_version();
        self.request_redraw();
        true
    }

    /// 把标签切换或窗格切换前遗留的单元格编辑写回旧文档；当前标签仍在编辑时不做任何事。
    pub(crate) fn commit_hidden_notebook_edit(&mut self) {
        let Some(edit) = self.preview.notebook.edit.as_ref() else {
            return;
        };
        let Some(old) = self.preview.notebook.doc else {
            return;
        };
        if self.editor.active().map(|doc| doc.id) == Some(old) {
            return;
        }
        let (cell, text) = (edit.cell, edit.text.clone());
        self.preview.notebook.edit = None;
        self.apply_notebook_source_to_doc(old, cell, &text);
    }

    /// 修改当前标签的笔记本：调用 `mutate`，写回文档。
    fn mutate_notebook(&mut self, mutate: impl FnOnce(&mut Notebook)) -> bool {
        let Some(notebook) = self.active_notebook() else {
            return false;
        };
        let mut notebook = (*notebook).clone();
        mutate(&mut notebook);
        self.rewrite_notebook(notebook)
    }

    /// 把第 `cell` 格的源码改成 `text`（写回指定文档，含未保存的修改）。
    fn apply_notebook_source_to_doc(&mut self, doc_id: DocumentId, cell: usize, text: &str) {
        let changed = {
            let Some(doc) = self
                .editor
                .documents
                .iter_mut()
                .find(|doc| doc.id == doc_id)
            else {
                return;
            };
            let Some(notebook) = doc
                .notebook
                .as_ref()
                .and_then(|view| view.notebook())
                .cloned()
            else {
                return;
            };
            if notebook.cells.get(cell).map(|c| c.source.as_str()) == Some(text) {
                return;
            }
            let mut notebook = (*notebook).clone();
            notebook.set_source(cell, text) && doc.rewrite_notebook(notebook)
        };
        if changed {
            if self.editor.active().map(|doc| doc.id) == Some(doc_id) {
                self.preview.notebook.live_version =
                    self.preview.notebook.live_version.wrapping_add(1);
            }
            self.request_redraw();
        }
    }

    /// 结束正在进行的单元格编辑，把文字写回笔记本。
    pub(crate) fn notebook_commit_edit(&mut self) {
        if let Some(edit) = self.preview.notebook.edit.take() {
            let target = self
                .preview
                .notebook
                .doc
                .or_else(|| self.editor.active().map(|doc| doc.id));
            if let Some(doc_id) = target {
                self.preview.notebook.doc = Some(doc_id);
                self.apply_notebook_source_to_doc(doc_id, edit.cell, &edit.text);
            }
            self.request_redraw();
        }
    }

    /// 正在编辑单元格时，把输入法提交的文字插到光标处；不在编辑时返回 `false`。
    pub(crate) fn notebook_insert_text(&mut self, text: &str) -> bool {
        let Some(edit) = self.preview.notebook.edit.as_mut() else {
            return false;
        };
        if text.is_empty() {
            return true;
        }
        let before = edit.revision();
        edit.insert_typed(text);
        let changed = edit.revision() != before;
        self.notebook_after_edit(changed);
        true
    }

    /// 查找本机上的 Python 解释器（只查找一次）。
    fn notebook_discover_runtimes(&mut self) {
        if self.preview.notebook.kernel.discovered {
            return;
        }
        self.preview.notebook.kernel.discovered = true;
        let root = self.editor.root().map(Path::to_path_buf);
        let folders: Vec<PathBuf> = root.into_iter().chain(self.extra_folders()).collect();
        let home = home_dir();
        let path = std::env::var_os("PATH");
        let places = Places {
            folders: &folders,
            home: home.as_deref(),
            path: path.as_deref(),
            windows: cfg!(windows),
        };
        let runtimes = found::interpreters(&places)
            .into_iter()
            .map(|interpreter| {
                let detail = match interpreter.env.root() {
                    Some(root) => root.display().to_string(),
                    None => "system".to_owned(),
                };
                Runtime::new(interpreter.python, interpreter.version.as_deref(), detail)
            })
            .collect();
        self.preview.notebook.kernel.runtimes = runtimes;
    }

    /// 选定第 `index` 个解释器：关掉旧内核，下一次执行时用新的解释器启动。
    fn notebook_pick_runtime(&mut self, index: usize) {
        let Some(runtime) = self.preview.notebook.kernel.runtimes.get(index).cloned() else {
            self.preview.notebook.kernel.picker = None;
            return;
        };
        self.preview.notebook.kernel.picker = None;
        if self.preview.notebook.kernel.runtime.as_ref() == Some(&runtime) {
            return;
        }
        if let Some(client) = self.preview.notebook.kernel.client.as_mut() {
            client.shutdown();
        }
        self.preview.notebook.kernel.client = None;
        self.preview.notebook.kernel.running = None;
        self.preview.notebook.kernel.queue.clear();
        self.preview.notebook.kernel.status = KernelStatus::Off;
        self.preview.notebook.kernel.runtime = Some(runtime);
        self.notebook_bump_output_version();
        // 选定解释器后立即启动内核，不必等第一次运行。
        self.notebook_ensure_kernel();
        self.request_redraw();
    }

    /// 打开或关掉解释器选择列表（状态栏上的内核按钮和预览里的按钮共用）。
    pub(in crate::app) fn notebook_toggle_picker(&mut self) {
        if self.preview.notebook.kernel.picker.is_some() {
            self.preview.notebook.kernel.picker = None;
            self.request_redraw();
            return;
        }
        self.notebook_discover_runtimes();
        let selected = self
            .preview
            .notebook
            .kernel
            .runtime
            .as_ref()
            .and_then(|runtime| {
                self.preview
                    .notebook
                    .kernel
                    .runtimes
                    .iter()
                    .position(|item| item == runtime)
            })
            .unwrap_or(0);
        self.preview.notebook.kernel.picker = Some(selected);
        self.request_redraw();
    }

    /// 确保内核已启动：没有选解释器时用找到的第一个。返回是否可以执行代码。
    fn notebook_ensure_kernel(&mut self) -> bool {
        if self.preview.notebook.kernel.status == KernelStatus::Ready
            && self.preview.notebook.kernel.client.is_some()
        {
            return true;
        }
        if self.preview.notebook.kernel.status == KernelStatus::Starting
            && self.preview.notebook.kernel.client.is_some()
        {
            return true;
        }
        self.notebook_discover_runtimes();
        if self.preview.notebook.kernel.runtime.is_none() {
            self.preview.notebook.kernel.runtime =
                self.preview.notebook.kernel.runtimes.first().cloned();
        }
        let Some(runtime) = self.preview.notebook.kernel.runtime.clone() else {
            self.flash(t!("preview-notebook-no-runtime"));
            return false;
        };
        // 内核的工作目录：笔记本所在目录（与 Jupyter/Zed 一致），使相对路径（如
        // `../data/...`）按笔记本位置解析。
        let notebook_dir = self
            .editor
            .active()
            .and_then(|doc| doc.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let root = self.editor.root().map(Path::to_path_buf);
        let cwd = kernel_working_dir(root, notebook_dir);
        match KernelClient::start(runtime, self.link.proxy.clone(), cwd) {
            Ok(client) => {
                self.preview.notebook.kernel.client = Some(client);
                self.preview.notebook.kernel.status = KernelStatus::Starting;
                true
            }
            Err(reason) => {
                self.preview.notebook.kernel.status = KernelStatus::Failed(reason.clone());
                self.flash(t!("preview-notebook-kernel-failed", reason = reason));
                false
            }
        }
    }

    /// 把排队的单元格交给内核执行；正在执行时只排队。
    pub(in crate::app) fn notebook_pump(&mut self) {
        loop {
            if self.preview.notebook.kernel.running.is_some() {
                return;
            }
            let Some(cell) = self.preview.notebook.kernel.queue.front().copied() else {
                return;
            };
            let Some(notebook) = self.active_notebook() else {
                return;
            };
            let Some(source) = notebook.cells.get(cell).map(|c| c.source.clone()) else {
                self.preview.notebook.kernel.queue.pop_front();
                continue;
            };
            let Some(client) = self.preview.notebook.kernel.client.as_mut() else {
                return;
            };
            let result = client.execute(&source);
            // 只有在已有 notebook/client 后才移除 request；execute 失败仍按旧逻辑丢弃。
            self.preview.notebook.kernel.queue.pop_front();
            match result {
                Some(id) => {
                    self.preview.notebook.kernel.running = Some(RunningCell {
                        cell,
                        id,
                        outputs: Vec::new(),
                        count: None,
                    });
                    self.notebook_bump_output_version();
                    self.request_redraw();
                    return;
                }
                None => {
                    self.preview.notebook.kernel.status =
                        KernelStatus::Failed(t!("preview-notebook-kernel-exited").to_string());
                    return;
                }
            }
        }
    }

    /// 运行第 `cell` 格；`advance` 为真（`Shift+Enter`）时运行后焦点移到下一格。
    pub(crate) fn notebook_run(&mut self, cell: usize, advance: bool) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let Some(target) = notebook.cells.get(cell) else {
            return;
        };
        if !target.kind.is_code() {
            // 非代码格（Markdown、原始文本）：不执行，只按需要移动焦点。
            let next = if advance && cell + 1 < notebook.cells.len() {
                cell + 1
            } else {
                cell
            };
            self.notebook_set_focus(Some(next));
            self.request_redraw();
            return;
        }
        if !self.notebook_ensure_kernel() {
            return;
        }
        let session = &mut self.preview.notebook.kernel;
        let already = session.running.as_ref().map(|r| r.cell) == Some(cell);
        if !already && !session.queue.contains(&cell) {
            session.queue.push_back(cell);
        }
        self.notebook_set_focus(Some(cell));
        self.notebook_pump();
        if advance {
            let next = if cell + 1 < notebook.cells.len() {
                cell + 1
            } else {
                cell
            };
            self.notebook_set_focus(Some(next));
        }
        self.request_redraw();
    }

    /// Thêm các cell vào hàng đợi mà không quét lại queue cho từng cell.
    fn notebook_queue_run_all(session: &mut KernelSession, cells: &[usize]) {
        let running = session.running.as_ref().map(|running| running.cell);
        let mut queued: HashSet<usize> = session.queue.iter().copied().collect();
        for &cell in cells {
            if running != Some(cell) && queued.insert(cell) {
                session.queue.push_back(cell);
            }
        }
    }

    /// 运行所有代码单元格。
    fn notebook_run_all(&mut self) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        if !self.notebook_ensure_kernel() {
            return;
        }
        let cells: Vec<usize> = notebook
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.kind.is_code())
            .map(|(i, _)| i)
            .collect();
        Self::notebook_queue_run_all(&mut self.preview.notebook.kernel, &cells);
        self.notebook_pump();
        self.request_redraw();
    }

    /// 重启内核（取消正在执行和排队的单元格）。
    fn notebook_restart(&mut self) {
        if let Some(client) = self.preview.notebook.kernel.client.as_mut() {
            client.shutdown();
        }
        self.preview.notebook.kernel.client = None;
        self.preview.notebook.kernel.running = None;
        self.preview.notebook.kernel.queue.clear();
        self.preview.notebook.kernel.status = KernelStatus::Off;
        self.notebook_bump_output_version();
        if self.preview.notebook.kernel.runtime.is_some() {
            self.notebook_ensure_kernel();
        }
        self.request_redraw();
    }

    /// 清空所有代码格的输出和执行序号（写回文档）。
    fn notebook_clear_outputs(&mut self) {
        self.notebook_commit_edit();
        self.notebook_reset_output_state();
        self.preview.notebook.kernel.running = None;
        self.preview.notebook.kernel.queue.clear();
        self.mutate_notebook(|notebook| {
            for cell in &mut notebook.cells {
                if cell.kind.is_code() {
                    cell.execution_count = None;
                    cell.outputs.clear();
                    cell.outputs_truncated = false;
                }
            }
        });
        self.notebook_bump_output_version();
    }

    /// 开始编辑第 `cell` 格，光标放在 `caret`（字节偏移）处。
    fn notebook_start_edit(&mut self, cell: usize, caret: usize, extend: bool) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let Some(source) = notebook.cells.get(cell).map(|c| c.source.clone()) else {
            return;
        };
        self.notebook_set_focus(Some(cell));
        if let Some(edit) = self.preview.notebook.edit.as_mut()
            && edit.cell == cell
        {
            edit.move_to(caret, extend);
            self.notebook_ensure_caret_visible();
            return;
        }
        self.notebook_commit_edit();
        self.preview.notebook.edit = Some(CellEdit::new(cell, source, caret));
        self.notebook_ensure_caret_visible();
        self.request_redraw();
    }

    /// 同步命令模式的选中列表与焦点：去掉越界项，保证 `focus` 在选中列表里。
    fn notebook_normalize_selection(&mut self, count: usize) {
        let notebook = &mut self.preview.notebook;
        notebook.selected.retain(|&cell| cell < count);
        notebook.selected.sort_unstable();
        notebook.selected.dedup();
        if let Some(focus) = notebook.focus
            && focus >= count
        {
            notebook.focus = None;
        }
        if notebook.selected.is_empty() {
            if let Some(focus) = notebook.focus {
                notebook.selected.push(focus);
            }
            notebook.selection_anchor = notebook.focus;
        } else {
            if let Some(focus) = notebook.focus {
                if !notebook.selected.contains(&focus) {
                    notebook.focus = Some(notebook.selected[0]);
                }
            } else {
                notebook.focus = Some(notebook.selected[0]);
            }
            if notebook
                .selection_anchor
                .is_none_or(|anchor| anchor >= count)
            {
                notebook.selection_anchor = notebook.focus;
            }
        }
    }

    /// 设置当前焦点格并同步命令模式选区（不滚动）。
    fn notebook_set_focus(&mut self, cell: Option<usize>) {
        self.preview.notebook.focus = cell;
        self.preview.notebook.selected = cell.into_iter().collect();
        self.preview.notebook.selection_anchor = cell;
    }

    /// 命令模式下当前选中的单元格；没有选中时返回焦点格。
    pub(crate) fn notebook_selected_cells(&self) -> Vec<usize> {
        if !self.preview.notebook.selected.is_empty() {
            return self.preview.notebook.selected.clone();
        }
        self.preview.notebook.focus.into_iter().collect()
    }

    /// 选中第 `cell` 格；`extend` 为真时从锚点扩展到该格。
    fn notebook_select_cell(&mut self, cell: usize, extend: bool) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let count = notebook.cells.len();
        if count == 0 {
            return;
        }
        let cell = cell.min(count - 1);
        let state = &mut self.preview.notebook;
        if extend {
            let anchor = state.selection_anchor.or(state.focus).unwrap_or(cell);
            let anchor = anchor.min(count - 1);
            let (lo, hi) = if anchor <= cell {
                (anchor, cell)
            } else {
                (cell, anchor)
            };
            state.selected = (lo..=hi).collect();
            state.selection_anchor = Some(anchor);
            state.focus = Some(cell);
        } else {
            state.selected = vec![cell];
            state.selection_anchor = Some(cell);
            state.focus = Some(cell);
        }
        self.notebook_scroll_to_cell(cell);
        self.request_redraw();
    }

    /// 命令模式上下移动选中单元格：`delta` 为 -1/1；`extend` 为真时扩展多选。
    fn notebook_move_selection(&mut self, delta: isize, extend: bool) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let count = notebook.cells.len();
        if count == 0 {
            return;
        }
        let Some(current) = self
            .preview
            .notebook
            .focus
            .or_else(|| self.preview.notebook.selected.first().copied())
        else {
            let cell = if delta < 0 { count - 1 } else { 0 };
            self.notebook_select_cell(cell, false);
            return;
        };
        let next = (current as isize + delta).clamp(0, count as isize - 1) as usize;
        if !extend && next == current && self.preview.notebook.focus == Some(current) {
            return;
        }
        self.notebook_select_cell(next, extend);
    }

    /// 在 `at` 处插入一个空单元格（Markdown 或代码）、选中并开始编辑。
    fn notebook_insert_cell(&mut self, at: usize, markdown: bool) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let at = at.min(notebook.cells.len());
        let mut notebook = (*notebook).clone();
        let fresh = if markdown {
            winc_notebook::new_markdown_cell()
        } else {
            winc_notebook::new_code_cell()
        };
        let at = notebook.insert_cell(at, fresh);
        if self.rewrite_notebook(notebook) {
            self.notebook_remap_kernel_cells(|cell| Some(if cell >= at { cell + 1 } else { cell }));
            self.notebook_reset_cell_ui();
            let len = self
                .active_notebook()
                .map(|notebook| notebook.cells.len())
                .unwrap_or(at + 1);
            self.notebook_normalize_selection(len);
            self.notebook_select_cell(at, false);
            self.preview.notebook.edit = Some(CellEdit::new(at, String::new(), 0));
            self.request_redraw();
        }
    }

    /// 在活跃单元格下方插入一个空单元格（Markdown 或代码）并开始编辑。
    fn notebook_add_cell(&mut self, cell: usize, markdown: bool) {
        self.notebook_insert_cell(cell.saturating_add(1), markdown);
    }

    /// 删除当前选中的单元格（至少保留一个空代码格）。
    fn notebook_delete_selected(&mut self) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let len = notebook.cells.len();
        let mut cells = self.notebook_selected_cells();
        cells.retain(|&cell| cell < len);
        cells.sort_unstable();
        cells.dedup();
        if cells.is_empty() || len == 0 {
            return;
        }
        if cells.len() >= len {
            // 全部删掉时留下一个空代码格，避免出现没有单元格的笔记本。
            let mut notebook = (*notebook).clone();
            notebook.cells.clear();
            notebook.cells.push(winc_notebook::new_code_cell());
            self.preview.notebook.edit = None;
            self.notebook_reset_cell_ui();
            if self.rewrite_notebook(notebook) {
                self.notebook_remap_kernel_cells(|_| None);
                self.preview.notebook.focus = Some(0);
                self.preview.notebook.selected = vec![0];
                self.preview.notebook.selection_anchor = Some(0);
                self.request_redraw();
            }
            return;
        }
        let first = cells[0];
        let new_len = len - cells.len();
        let mut notebook = (*notebook).clone();
        for &cell in cells.iter().rev() {
            notebook.remove_cell(cell);
        }
        self.preview.notebook.edit = None;
        self.notebook_reset_cell_ui();
        if self.rewrite_notebook(notebook) {
            self.notebook_remap_kernel_cells(|cell| {
                if cells.binary_search(&cell).is_ok() {
                    None
                } else {
                    Some(cell - cells.iter().filter(|&&deleted| deleted < cell).count())
                }
            });
            let focus = first.min(new_len.saturating_sub(1));
            self.preview.notebook.focus = Some(focus);
            self.preview.notebook.selected = vec![focus];
            self.preview.notebook.selection_anchor = Some(focus);
            self.request_redraw();
        }
    }

    /// 把选中的单元格上移（`delta < 0`）或下移（`delta > 0`）一格，并写回文档。
    fn notebook_move_cells(&mut self, delta: i32) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        if delta == 0 || notebook.cells.len() <= 1 {
            return;
        }
        let len = notebook.cells.len();
        let mut cells = self.notebook_selected_cells();
        cells.retain(|&cell| cell < len);
        cells.sort_unstable();
        cells.dedup();
        if cells.is_empty() {
            return;
        }
        let first = cells[0];
        let last = *cells.last().unwrap();
        let count = last - first + 1;
        let target = if delta < 0 {
            match first.checked_sub(1) {
                Some(at) => at,
                None => return,
            }
        } else if last + 1 < len {
            first + 1
        } else {
            return;
        };
        let focus = self.preview.notebook.focus.unwrap_or(first);
        let focus_offset = focus.saturating_sub(first).min(count.saturating_sub(1));
        let mut notebook = (*notebook).clone();
        let moved: Vec<winc_notebook::Cell> = notebook.cells.drain(first..=last).collect();
        let insert_at = target.min(notebook.cells.len());
        notebook.cells.splice(insert_at..insert_at, moved);
        let new_first = insert_at;
        let new_focus = (new_first + focus_offset).min(len - 1);
        let anchor_offset = self
            .preview
            .notebook
            .selection_anchor
            .map(|anchor| anchor.saturating_sub(first).min(count - 1));
        self.preview.notebook.edit = None;
        self.notebook_reset_cell_ui();
        if self.rewrite_notebook(notebook) {
            let span = first..=last;
            self.notebook_remap_kernel_cells(|cell| {
                if span.contains(&cell) {
                    Some(insert_at + (cell - first))
                } else if cell < first && cell >= insert_at {
                    Some(cell + count)
                } else if cell > last && cell < insert_at + count {
                    Some(cell - count)
                } else {
                    Some(cell)
                }
            });
            self.preview.notebook.focus = Some(new_focus);
            self.preview.notebook.selected = (new_first..new_first + count).collect();
            self.preview.notebook.selection_anchor = anchor_offset.map(|offset| new_first + offset);
            self.request_redraw();
        }
    }

    /// 把选中的单元格改成 Markdown（`true`）或代码（`false`）。
    fn notebook_change_cell_kind(&mut self, markdown: bool) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let len = notebook.cells.len();
        let mut cells = self.notebook_selected_cells();
        cells.retain(|&cell| cell < len);
        cells.sort_unstable();
        cells.dedup();
        if cells.is_empty() {
            return;
        }
        let mut notebook = (*notebook).clone();
        let mut changed = false;
        for cell in cells {
            let Some(target) = notebook.cells.get_mut(cell) else {
                continue;
            };
            let want = if markdown {
                CellKind::Markdown
            } else {
                CellKind::Code
            };
            if target.kind == want {
                continue;
            }
            target.kind = want;
            if markdown {
                target.outputs.clear();
                target.outputs_truncated = false;
                target.execution_count = None;
            } else {
                target.attachments.clear();
            }
            changed = true;
        }
        if changed && self.rewrite_notebook(notebook) {
            if let Some(notebook) = self.active_notebook() {
                self.notebook_remap_kernel_cells(|cell| {
                    notebook
                        .cells
                        .get(cell)
                        .is_some_and(|cell| cell.kind.is_code())
                        .then_some(cell)
                });
            }
            self.notebook_reset_output_state();
            self.notebook_normalize_selection(len);
            self.request_redraw();
        }
    }

    /// 命令模式复制选中单元格到内部剪贴板；`cut` 为真时同时删除。
    fn notebook_copy_cells(&mut self, cut: bool) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let cells = self.notebook_selected_cells();
        let copied: Vec<winc_notebook::Cell> = cells
            .iter()
            .filter_map(|&cell| notebook.cells.get(cell).cloned())
            .collect();
        if copied.is_empty() {
            return;
        }
        self.preview.notebook.cell_clipboard = copied;
        if cut {
            self.notebook_delete_selected();
        }
        self.request_redraw();
    }

    /// 把内部剪贴板的单元格粘贴到选区下方并选中粘贴结果。
    fn notebook_paste_cells(&mut self) {
        self.notebook_commit_edit();
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        if self.preview.notebook.cell_clipboard.is_empty() || notebook.cells.len() == 0 {
            return;
        }
        let cells = self.notebook_selected_cells();
        let len = notebook.cells.len();
        let after = cells
            .iter()
            .copied()
            .filter(|&cell| cell < len)
            .max()
            .or(self.preview.notebook.focus)
            .unwrap_or(len - 1);
        let at = (after + 1).min(len);
        let pasted = self.preview.notebook.cell_clipboard.clone();
        let count = pasted.len();
        let mut notebook = (*notebook).clone();
        for (offset, cell) in pasted.into_iter().enumerate() {
            notebook.insert_cell(at + offset, cell);
        }
        self.preview.notebook.edit = None;
        self.notebook_reset_cell_ui();
        if self.rewrite_notebook(notebook) {
            self.notebook_remap_kernel_cells(|cell| {
                Some(if cell >= at { cell + count } else { cell })
            });
            let new_len = self
                .active_notebook()
                .map(|notebook| notebook.cells.len())
                .unwrap_or(at + count);
            self.notebook_normalize_selection(new_len);
            let focus = at.min(new_len.saturating_sub(1));
            self.preview.notebook.focus = Some(focus);
            self.preview.notebook.selected = (at..at + count).collect();
            self.preview.notebook.selection_anchor = Some(focus);
            self.notebook_scroll_to_cell(focus);
            self.request_redraw();
        }
    }

    /// 切换行号显示：`all` 为真时切换所有单元格，否则切换当前选中的单元格。
    fn notebook_toggle_line_numbers(&mut self, all: bool) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let len = notebook.cells.len();
        if len == 0 {
            return;
        }
        if all {
            let hidden = &mut self.preview.notebook.hidden_line_numbers;
            hidden.retain(|&cell| cell < len);
            if hidden.len() == len {
                hidden.clear();
            } else {
                *hidden = (0..len).collect();
            }
        } else {
            let cells = self.notebook_selected_cells();
            let hidden = &mut self.preview.notebook.hidden_line_numbers;
            for cell in cells {
                if cell >= len {
                    continue;
                }
                if !hidden.remove(&cell) {
                    hidden.insert(cell);
                }
            }
        }
        self.request_redraw();
    }

    /// 在命令模式运行选中的代码格；`advance` 为真时运行后把焦点移到下一格。
    fn notebook_run_selection(&mut self, advance: bool) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let len = notebook.cells.len();
        if len == 0 {
            return;
        }
        let cells = self.notebook_selected_cells();
        let focus = self
            .preview
            .notebook
            .focus
            .or_else(|| cells.first().copied())
            .unwrap_or(0);
        for &cell in &cells {
            if notebook
                .cells
                .get(cell)
                .is_some_and(|cell| cell.kind.is_code())
            {
                self.notebook_run(cell, false);
            }
        }
        if advance {
            let next = (focus + 1).min(len - 1);
            self.notebook_select_cell(next, false);
        }
    }

    /// 命令模式 `Alt+Enter`：运行当前格，在下方插入新代码格并进入编辑。
    fn notebook_run_and_insert_below(&mut self) {
        let Some(focus) = self.preview.notebook.focus else {
            return;
        };
        self.notebook_run(focus, false);
        self.notebook_insert_cell(focus + 1, false);
    }

    /// 清空与单元格序号有关的界面状态（插入、移动、删除后调用）。
    fn notebook_reset_cell_ui(&mut self) {
        self.notebook_reset_output_state();
        self.preview.notebook.hidden_line_numbers.clear();
    }

    /// 清空与单元格序号有关的输出界面状态（插入、移动、删除后调用）。
    fn notebook_reset_output_state(&mut self) {
        self.preview.notebook.outputs_collapsed.clear();
        self.preview.notebook.outputs_expanded.clear();
        self.preview.notebook.output_menu = None;
        self.preview.notebook.output_scroll.clear();
        self.preview.notebook.output_drag_cell = None;
    }

    /// 单元格顺序变化后，把正在执行和排队等待的格号按 `map` 映射到新格号；
    /// `map` 返回 `None` 表示该格已删除或不再是代码格。
    fn notebook_remap_kernel_cells(&mut self, map: impl Fn(usize) -> Option<usize>) {
        let session = &mut self.preview.notebook.kernel;
        if let Some(cell) = session.running.as_ref().map(|running| running.cell) {
            match map(cell) {
                Some(cell) => {
                    if let Some(running) = session.running.as_mut() {
                        running.cell = cell;
                    }
                }
                None => session.running = None,
            }
        }
        let mut queue = VecDeque::new();
        for cell in session.queue.drain(..) {
            if let Some(cell) = map(cell)
                && !queue.contains(&cell)
            {
                queue.push_back(cell);
            }
        }
        session.queue = queue;
    }

    /// Ánh xạ chỉ số ô từ snapshot trước sang sau undo/redo. Ưu tiên `id`;
    /// với ô không có `id`, chỉ nhận nội dung khớp duy nhất. Trường hợp mơ hồ
    /// để `None` để không gắn output vào ô khác.
    fn notebook_cell_map(before: &Notebook, after: &Notebook) -> Vec<Option<usize>> {
        if before.cells == after.cells {
            return (0..before.cells.len()).map(Some).collect();
        }

        let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut by_source: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        for (index, cell) in after.cells.iter().enumerate() {
            if let Some(id) = cell.id.as_deref() {
                by_id.entry(id).or_default().push(index);
            }
            by_source
                .entry((cell.kind.as_str(), cell.source.as_str()))
                .or_default()
                .push(index);
        }

        let mut map = vec![None; before.cells.len()];
        let mut used = vec![false; after.cells.len()];
        let mut reordered = false;
        let mut ambiguous = false;

        // Notebook format 4.5 có id ổn định ngay cả khi source/output đổi.
        for (old_index, old) in before.cells.iter().enumerate() {
            let Some(id) = old.id.as_deref() else {
                continue;
            };
            let Some(candidates) = by_id.get(id) else {
                continue;
            };
            if candidates.len() == 1 {
                let new_index = candidates[0];
                if used[new_index] {
                    ambiguous = true;
                } else {
                    map[old_index] = Some(new_index);
                    used[new_index] = true;
                    reordered |= new_index != old_index;
                }
            } else if !candidates.is_empty() {
                ambiguous = true;
            }
        }

        // Với file cũ không có id, so khớp cả ô để tránh nhầm các ô cùng source.
        for (old_index, old) in before.cells.iter().enumerate() {
            if old.id.is_some() || map[old_index].is_some() {
                continue;
            }
            let key = (old.kind.as_str(), old.source.as_str());
            let Some(candidates) = by_source.get(&key) else {
                continue;
            };
            let mut matches = candidates
                .iter()
                .copied()
                .filter(|&new_index| after.cells[new_index] == *old);
            let Some(new_index) = matches.next() else {
                continue;
            };
            if matches.next().is_some() || used[new_index] {
                ambiguous = true;
                continue;
            }
            map[old_index] = Some(new_index);
            used[new_index] = true;
            reordered |= new_index != old_index;
        }

        // Sửa source/kind trong cùng số ô không làm đổi vị trí. Nếu đã có ô
        // bị di chuyển hoặc khớp mơ hồ thì không suy diễn tiếp để an toàn.
        if before.cells.len() == after.cells.len() && !reordered && !ambiguous {
            for (old_index, old) in before.cells.iter().enumerate() {
                if old.id.is_some() || map[old_index].is_some() || used[old_index] {
                    continue;
                }
                map[old_index] = Some(old_index);
                used[old_index] = true;
            }
        }
        map
    }

    /// Ánh xạ mọi state UI gắn với số ô sau undo/redo. Ô bị xoá hoặc
    /// ánh xạ mơ hồ sẽ bỏ state thay vì giữ một chỉ số cũ có thể trỏ sang ô khác.
    fn notebook_remap_cell_ui_for_snapshot(&mut self, map: &[Option<usize>]) {
        fn remap(map: &[Option<usize>], cell: usize) -> Option<usize> {
            map.get(cell).copied().flatten()
        }

        let state = &mut self.preview.notebook;
        state.outputs_collapsed = std::mem::take(&mut state.outputs_collapsed)
            .into_iter()
            .filter_map(|cell| remap(map, cell))
            .collect();
        state.outputs_expanded = std::mem::take(&mut state.outputs_expanded)
            .into_iter()
            .filter_map(|cell| remap(map, cell))
            .collect();
        state.hidden_line_numbers = std::mem::take(&mut state.hidden_line_numbers)
            .into_iter()
            .filter_map(|cell| remap(map, cell))
            .collect();
        state.output_scroll = std::mem::take(&mut state.output_scroll)
            .into_iter()
            .filter_map(|(cell, scroll)| remap(map, cell).map(|cell| (cell, scroll)))
            .collect();
        state.selected = std::mem::take(&mut state.selected)
            .into_iter()
            .filter_map(|cell| remap(map, cell))
            .collect();
        state.selected.sort_unstable();
        state.selected.dedup();
        state.focus = state.focus.and_then(|cell| remap(map, cell));
        state.selection_anchor = state.selection_anchor.and_then(|cell| remap(map, cell));
        state.output_drag_cell = state.output_drag_cell.and_then(|cell| remap(map, cell));
        state.output_menu = state.output_menu.and_then(|cell| remap(map, cell));
    }

    /// Cập nhật kernel và UI sau khi undo/redo đã đổi danh sách ô.
    fn notebook_remap_kernel_cells_for_snapshot(&mut self, before: &Notebook, after: &Notebook) {
        let map = Self::notebook_cell_map(before, after);
        self.notebook_remap_kernel_cells(|cell| {
            let old = before.cells.get(cell)?;
            let new = map.get(cell).copied().flatten()?;
            let target = after.cells.get(new)?;
            (old.kind == target.kind).then_some(new)
        });
        self.notebook_remap_cell_ui_for_snapshot(&map);
        self.notebook_normalize_selection(after.cells.len());
    }

    /// 折叠或展开第 `cell` 格的输出。
    fn notebook_toggle_output(&mut self, cell: usize) {
        if self.preview.notebook.outputs_collapsed.contains(&cell) {
            self.preview.notebook.outputs_collapsed.remove(&cell);
        } else {
            self.preview.notebook.outputs_collapsed.insert(cell);
        }
        self.preview.notebook.output_menu = None;
        self.request_redraw();
    }

    /// 折叠或展开所有代码格的输出。
    fn notebook_toggle_all_outputs(&mut self) {
        let Some(notebook) = self.active_notebook() else {
            return;
        };
        let cells: Vec<usize> = notebook
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.kind.is_code() && !cell.outputs.is_empty())
            .map(|(i, _)| i)
            .collect();
        let all_collapsed = !cells.is_empty()
            && cells
                .iter()
                .all(|i| self.preview.notebook.outputs_collapsed.contains(i));
        for cell in cells {
            if all_collapsed {
                self.preview.notebook.outputs_collapsed.remove(&cell);
            } else {
                self.preview.notebook.outputs_collapsed.insert(cell);
            }
        }
        self.preview.notebook.output_menu = None;
        self.request_redraw();
    }

    /// 打开或关闭第 `cell` 格的输出菜单。
    fn notebook_toggle_output_menu(&mut self, cell: usize) {
        if self.preview.notebook.output_menu == Some(cell) {
            self.preview.notebook.output_menu = None;
        } else {
            self.preview.notebook.output_menu = Some(cell);
        }
        self.request_redraw();
    }

    /// 切换第 `cell` 格输出是紧凑显示（限制高度）还是完整显示。
    fn notebook_toggle_output_compact(&mut self, cell: usize) {
        if self.preview.notebook.outputs_expanded.contains(&cell) {
            self.preview.notebook.outputs_expanded.remove(&cell);
        } else {
            self.preview.notebook.outputs_collapsed.remove(&cell);
            self.preview.notebook.outputs_expanded.insert(cell);
        }
        self.preview.notebook.output_menu = None;
        self.request_redraw();
    }

    /// 清空第 `cell` 格的输出和执行序号（写回文档）。
    fn notebook_clear_cell_output(&mut self, cell: usize) {
        self.preview.notebook.output_menu = None;
        self.preview.notebook.outputs_collapsed.remove(&cell);
        self.preview.notebook.outputs_expanded.remove(&cell);
        self.mutate_notebook(|notebook| {
            if let Some(target) = notebook.cells.get_mut(cell)
                && target.kind.is_code()
            {
                target.execution_count = None;
                target.outputs.clear();
                target.outputs_truncated = false;
            }
        });
        self.notebook_bump_output_version();
        self.request_redraw();
    }

    /// 中断正在执行的那一格。
    fn notebook_interrupt(&mut self) {
        if let Some(client) = self.preview.notebook.kernel.client.as_mut() {
            let _ = client.interrupt();
        }
        self.request_redraw();
    }

    /// 撤销当前文档最近一次修改（删除、移动、插入单元格或整格编辑），并让预览重新解析。
    fn notebook_undo(&mut self, redo: bool) {
        self.preview.notebook.edit = None;
        self.preview.notebook.output_menu = None;
        // Kể cả kernel idle, vẫn phải cập nhật parsed snapshot để lần run tiếp theo
        // không đọc source/cell index của revision trước undo.
        let before = self.active_notebook().map(|notebook| (*notebook).clone());
        let page = self.page_lines();
        let tab_width = self.editor.active_tab_width();
        let command = if redo { Command::Redo } else { Command::Undo };
        let after_text = {
            let Some(doc) = self.editor.active_mut() else {
                return;
            };
            if doc.edit_blocked(&command).is_some() {
                return;
            }
            let previous_revision = doc.revision;
            doc.execute_with_auto_pairs(command, page, tab_width, self.config.auto_pairs);
            let revision = doc.revision;
            if revision == previous_revision || before.is_none() {
                None
            } else {
                doc.text().rope().map(|rope| (rope.to_string(), revision))
            }
        };
        if let (Some(before), Some((text, revision))) = (before, after_text) {
            match winc_notebook::parse_notebook(&text, &Limits::default()) {
                Ok(after) => {
                    self.notebook_remap_kernel_cells_for_snapshot(&before, &after);
                    // Cập nhật snapshot ngay để undo/redo liên tiếp dùng đúng trạng thái.
                    // set_notebook sẽ từ chối nếu revision đã bị phiên bản mới hơn thay thế.
                    let accepted = self
                        .editor
                        .active_mut()
                        .is_some_and(|doc| doc.set_notebook(revision, Ok(after)));
                    if !accepted {
                        self.preview.notebook.kernel.running = None;
                        self.preview.notebook.kernel.queue.clear();
                    }
                }
                Err(_) => {
                    // Không đoán vị trí khi notebook đã không còn hợp lệ.
                    self.preview.notebook.kernel.running = None;
                    self.preview.notebook.kernel.queue.clear();
                }
            }
        }
        self.notebook_bump_output_version();
        self.request_redraw();
    }

    /// 选中并删除第 `cell` 格（写回文档）。
    fn notebook_delete_cell(&mut self, cell: usize) {
        self.notebook_select_cell(cell, false);
        self.notebook_delete_selected();
    }

    /// 选中第 `cell` 格并上移/下移一格。
    fn notebook_move_cell(&mut self, cell: usize, delta: i32) {
        self.notebook_select_cell(cell, false);
        self.notebook_move_cells(delta);
    }

    /// 收取内核事件，更新正在执行的单元格和输出；内核退出时进入失败状态。
    pub(crate) fn poll_kernel(&mut self) {
        let Some(client) = self.preview.notebook.kernel.client.as_ref() else {
            return;
        };
        let mut events = Vec::new();
        while let Some(event) = client.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                KernelEvent::Ready { version } => {
                    if let Some(client) = self.preview.notebook.kernel.client.as_mut() {
                        client.version = version;
                    }
                    self.preview.notebook.kernel.status = KernelStatus::Ready;
                }
                KernelEvent::Started {
                    id,
                    execution_count,
                } => {
                    if let Some(running) = self.preview.notebook.kernel.running.as_mut()
                        && running.id == id
                    {
                        running.count = execution_count;
                    }
                }
                KernelEvent::Stream { id, name, text } => {
                    if let Some(running) = self.preview.notebook.kernel.running.as_mut()
                        && running.id == id
                    {
                        match running.outputs.last_mut() {
                            Some(Output::Stream {
                                name: last,
                                text: body,
                            }) if *last == name => {
                                // 流输出累计到上限后不再追加，避免大量日志撑高内存。
                                let room = STREAM_LIMIT.saturating_sub(body.chars().count());
                                if room > 0 {
                                    body.extend(text.chars().take(room));
                                }
                            }
                            _ => {
                                let text: String = text.chars().take(STREAM_LIMIT).collect();
                                running
                                    .outputs
                                    .push(winc_notebook::stream_output(name, text));
                            }
                        }
                        self.notebook_bump_output_version();
                    }
                }
                KernelEvent::Display {
                    id,
                    result,
                    data,
                    metadata,
                    execution_count,
                } => {
                    if let Some(running) = self.preview.notebook.kernel.running.as_mut()
                        && running.id == id
                    {
                        let output = if result {
                            Output::ExecuteResult {
                                execution_count,
                                data,
                                metadata,
                            }
                        } else {
                            Output::DisplayData { data, metadata }
                        };
                        running.outputs.push(output);
                        self.notebook_bump_output_version();
                    }
                }
                KernelEvent::Error {
                    id,
                    ename,
                    evalue,
                    traceback,
                } => {
                    if let Some(running) = self.preview.notebook.kernel.running.as_mut()
                        && running.id == id
                    {
                        running.outputs.push(Output::Error {
                            ename,
                            evalue,
                            traceback,
                        });
                        self.notebook_bump_output_version();
                    }
                }
                KernelEvent::Clear { id } => {
                    if let Some(running) = self.preview.notebook.kernel.running.as_mut()
                        && running.id == id
                    {
                        running.outputs.clear();
                        self.notebook_bump_output_version();
                    }
                }
                KernelEvent::Done {
                    id,
                    execution_count,
                } => {
                    let finished = self
                        .preview
                        .notebook
                        .kernel
                        .running
                        .as_ref()
                        .is_some_and(|running| running.id == id);
                    if finished && let Some(running) = self.preview.notebook.kernel.running.take() {
                        let count = execution_count.or(running.count);
                        let cell = running.cell;
                        let outputs = running.outputs;
                        self.mutate_notebook(|notebook| {
                            notebook.set_outputs(cell, count, outputs);
                        });
                        self.notebook_bump_output_version();
                    }
                }
                KernelEvent::Fatal(reason) => {
                    // 内核的调试输出最后一行常常是失败的原因（例如缺少 ipykernel），一并显示。
                    let tail = self
                        .preview
                        .notebook
                        .kernel
                        .client
                        .as_ref()
                        .map(|client| client.error_tail())
                        .unwrap_or_default();
                    let reason = if tail.is_empty() {
                        reason
                    } else {
                        format!("{reason} ({tail})")
                    };
                    if let Some(client) = self.preview.notebook.kernel.client.as_mut() {
                        client.shutdown();
                    }
                    self.preview.notebook.kernel.client = None;
                    self.preview.notebook.kernel.running = None;
                    self.preview.notebook.kernel.queue.clear();
                    self.preview.notebook.kernel.status = KernelStatus::Failed(reason.clone());
                    self.notebook_bump_output_version();
                    self.flash(t!("preview-notebook-kernel-failed", reason = reason));
                    self.request_redraw();
                    return;
                }
                KernelEvent::Exited => {
                    self.preview.notebook.kernel.client = None;
                    if matches!(
                        self.preview.notebook.kernel.status,
                        KernelStatus::Ready | KernelStatus::Starting
                    ) {
                        self.preview.notebook.kernel.status = KernelStatus::Off;
                    }
                    self.preview.notebook.kernel.running = None;
                    self.preview.notebook.kernel.queue.clear();
                    self.notebook_bump_output_version();
                    self.request_redraw();
                    return;
                }
            }
        }
        self.notebook_pump();
        self.request_redraw();
    }

    /// 鼠标左键点击笔记本视图：工具栏按钮、解释器列表、单元格和空白处。
    pub(crate) fn click_notebook(&mut self, x: f32, y: f32, button: MouseButton) {
        if button != MouseButton::Left {
            return;
        }
        // 点击笔记本区域后键盘归编辑区：方向键和组合键作用于单元格，不落到文件树。
        self.set_focus(Focus::Editor);
        // 点击后收起悬停提示，鼠标再次移动时才会显示。
        self.preview.notebook.tip_hidden = true;
        // 解释器列表打开时先处理列表：点中一行即选定，点在列表外关掉后继续处理这次点击。
        if self.preview.notebook.kernel.picker.is_some() {
            let hit = self
                .preview
                .notebook
                .layout
                .runtimes
                .iter()
                .find(|(rect, _)| rect.contains(x, y))
                .map(|&(_, index)| index);
            if let Some(index) = hit {
                self.notebook_pick_runtime(index);
                return;
            }
            self.preview.notebook.kernel.picker = None;
            self.request_redraw();
        }
        // 工具栏、状态栏、右侧操作栏和单元格上的按钮。
        let pressed = self
            .preview
            .notebook
            .layout
            .buttons
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|&(_, id)| id);
        // 输出菜单打开时，点在菜单外先关闭它。
        if self.preview.notebook.output_menu.is_some()
            && !matches!(
                pressed,
                Some(
                    NotebookButton::OutputMenu(_)
                        | NotebookButton::OutputCompact(_)
                        | NotebookButton::OutputClear(_)
                )
            )
        {
            self.preview.notebook.output_menu = None;
            self.request_redraw();
        }
        if let Some(id) = pressed {
            self.notebook_commit_edit();
            match id {
                NotebookButton::RunAll => self.notebook_run_all(),
                NotebookButton::Restart => self.notebook_restart(),
                NotebookButton::Interrupt => self.notebook_interrupt(),
                NotebookButton::ClearOutputs => self.notebook_clear_outputs(),
                NotebookButton::ToggleAllOutputs => self.notebook_toggle_all_outputs(),
                NotebookButton::MoveUp(cell) => self.notebook_move_cell(cell, -1),
                NotebookButton::MoveDown(cell) => self.notebook_move_cell(cell, 1),
                NotebookButton::AddMarkdown(cell) => self.notebook_add_cell(cell, true),
                NotebookButton::AddCode(cell) => self.notebook_add_cell(cell, false),
                NotebookButton::CreateVenv => self.notebook_create_venv(),
                NotebookButton::Delete(cell) => self.notebook_delete_cell(cell),
                NotebookButton::Run(cell) => self.notebook_run(cell, false),
                NotebookButton::ToggleOutput(cell) => self.notebook_toggle_output(cell),
                NotebookButton::OutputMenu(cell) => self.notebook_toggle_output_menu(cell),
                NotebookButton::OutputCompact(cell) => self.notebook_toggle_output_compact(cell),
                NotebookButton::OutputClear(cell) => self.notebook_clear_cell_output(cell),
            }
            self.request_redraw();
            return;
        }
        // 点在单元格的整行上（卡片或左右空白）：选中它并把光标放到点中的行列。
        // 连击次数用于区分 Markdown 单元格的单击选中和双击编辑。
        let count = self.click_count(x, y);
        let slot = self
            .preview
            .notebook
            .layout
            .cells
            .iter()
            .find(|slot| slot.row.contains(x, y))
            .copied();
        if let Some(slot) = slot {
            let already = self
                .preview
                .notebook
                .edit
                .as_ref()
                .is_some_and(|edit| edit.cell == slot.cell);
            let shift_click = self.pointer.modifiers.shift_key();
            let ctrl_click = self.pointer.modifiers.control_key();
            // 未在编辑时，Shift/Ctrl+点击按命令模式扩展单元格选区。
            if !already && (shift_click || ctrl_click) && !self.pointer.modifiers.alt_key() {
                self.notebook_commit_edit();
                if ctrl_click && !shift_click {
                    let mut selected = self.preview.notebook.selected.clone();
                    if let Some(pos) = selected.iter().position(|&cell| cell == slot.cell) {
                        selected.remove(pos);
                    } else {
                        selected.push(slot.cell);
                    }
                    selected.sort_unstable();
                    selected.dedup();
                    self.preview.notebook.focus = Some(slot.cell);
                    self.preview.notebook.selected = selected;
                    if self.preview.notebook.selection_anchor.is_none() {
                        self.preview.notebook.selection_anchor = Some(slot.cell);
                    }
                    self.request_redraw();
                } else {
                    self.notebook_select_cell(slot.cell, true);
                }
                return;
            }
            if !slot.editable {
                self.notebook_commit_edit();
                self.notebook_set_focus(Some(slot.cell));
                self.request_redraw();
                return;
            }
            // 点在卡片两侧的空白：只选中该单元格，不进入编辑或放置光标。
            if !slot.card.contains(x, y) {
                self.notebook_commit_edit();
                self.notebook_set_focus(Some(slot.cell));
                self.request_redraw();
                return;
            }
            let Some(notebook) = self.active_notebook() else {
                return;
            };
            let Some(cell) = notebook.cells.get(slot.cell) else {
                return;
            };
            let markdown = matches!(cell.kind, CellKind::Markdown);
            // Markdown 单元格：单击只选中，双击才进入编辑。
            if markdown && !already && count < 2 {
                self.notebook_commit_edit();
                self.notebook_set_focus(Some(slot.cell));
                self.request_redraw();
                return;
            }
            // Click vào vùng output/header của code cell chỉ chọn cell, không
            // biến vị trí ngoài source thành caret ở dòng cuối.
            if !markdown && !self.notebook_editable_at(x, y) {
                self.notebook_commit_edit();
                self.notebook_set_focus(Some(slot.cell));
                self.request_redraw();
                return;
            }
            let source = match already {
                true => self
                    .preview
                    .notebook
                    .edit
                    .as_ref()
                    .map(|edit| edit.text.clone())
                    .unwrap_or_default(),
                false => cell.source.clone(),
            };
            let line_h = self.preview.notebook.layout.line_height.max(1.0);
            let cell_w = self.preview.notebook.layout.cell_width.max(1.0);
            let line = (((y - slot.text.1) / line_h).floor().max(0.0) as usize)
                .min(slot.lines.saturating_sub(1));
            let col = ((x - slot.text.0) / cell_w).round().max(0.0) as usize;
            let caret = CellEdit::new(slot.cell, source, 0);
            let at = caret.offset(line, col);
            // Alt+点击：在正在编辑的单元格里添加或移除一个光标。
            if already && self.pointer.modifiers.alt_key() {
                if let Some(edit) = self
                    .preview
                    .notebook
                    .edit
                    .as_mut()
                    .filter(|edit| edit.cell == slot.cell)
                {
                    edit.toggle_cursor_at(at);
                }
                self.request_redraw();
                return;
            }
            let extend = self.pointer.modifiers.shift_key();
            self.notebook_start_edit(slot.cell, at, extend);
            if count >= 2
                && let Some(edit) = self
                    .preview
                    .notebook
                    .edit
                    .as_mut()
                    .filter(|edit| edit.cell == slot.cell)
            {
                match count {
                    2 => edit.select_word_at(at),
                    _ => edit.select_line_at(at),
                }
            }
            self.pointer.drag = crate::app::Drag::NotebookCell { cell: slot.cell };
            self.request_redraw();
            return;
        }
        // 点在空白处：结束编辑，清除选中。
        self.notebook_commit_edit();
        self.notebook_set_focus(None);
        self.request_redraw();
    }

    /// 在正在编辑的单元格里拖动鼠标：按当前位置把光标移过去并保留选区锚点。
    pub(crate) fn notebook_drag_select(&mut self, x: f32, y: f32) {
        let crate::app::Drag::NotebookCell { cell } = self.pointer.drag else {
            return;
        };
        let Some(slot) = self
            .preview
            .notebook
            .layout
            .cells
            .iter()
            .find(|slot| slot.cell == cell)
            .copied()
        else {
            return;
        };
        let Some(edit) = self
            .preview
            .notebook
            .edit
            .as_ref()
            .filter(|edit| edit.cell == cell)
        else {
            return;
        };
        let line_h = self.preview.notebook.layout.line_height.max(1.0);
        let cell_w = self.preview.notebook.layout.cell_width.max(1.0);
        let line = (((y - slot.text.1) / line_h).floor().max(0.0) as usize)
            .min(slot.lines.saturating_sub(1));
        let col = ((x - slot.text.0) / cell_w).round().max(0.0) as usize;
        let at = edit.offset(line, col);
        self.notebook_start_edit(cell, at, true);
        self.notebook_ensure_caret_visible();
        self.request_redraw();
    }

    /// 单元格编辑后：文字有改动就刷新缓存版本，并请求重绘；同时滚动让光标保持可见。
    fn notebook_after_edit(&mut self, changed: bool) {
        if changed {
            self.preview.notebook.live_version = self.preview.notebook.live_version.wrapping_add(1);
        }
        self.notebook_ensure_caret_visible();
        self.request_redraw();
    }

    /// 正在编辑单元格时，滚动笔记本让主光标留在可见区域内（上下各留一点空隙）。
    pub(crate) fn notebook_ensure_caret_visible(&mut self) {
        let Some(edit) = self.preview.notebook.edit.as_ref() else {
            return;
        };
        let Some(slot) = self
            .preview
            .notebook
            .layout
            .cells
            .iter()
            .find(|slot| slot.cell == edit.cell)
            .copied()
        else {
            return;
        };
        let view = self.preview.notebook.layout.content;
        if view.h <= 0.0 {
            return;
        }
        let line_h = self.preview.notebook.layout.line_height.max(1.0);
        let Some(cell) = self
            .preview
            .notebook
            .cache
            .as_ref()
            .and_then(|cache| cache.cells.get(edit.cell))
        else {
            return;
        };
        let (line, _) = edit.line_col(edit.caret);
        // `text` và `card` đều là toạ độ cửa sổ của lần vẽ trước; hiệu của
        // chúng không đổi khi cuộn. Kết hợp với `cell.top` (toạ độ nội dung)
        // để nhiều lần gọi liên tiếp không cộng dồn scroll.
        let text_offset = slot.text.1 - slot.card.y;
        let caret_top = cell.top + text_offset + line as f32 * line_h;
        let scroll = self.preview.notebook.scroll as f32;
        let top = view.y + caret_top - scroll;
        let bottom = top + line_h;
        let margin = (line_h * 0.5).min(view.h * 0.25);
        let min = view.y + margin;
        let max = view.bottom() - margin;
        let next = if top < min {
            caret_top - margin
        } else if bottom > max {
            caret_top + line_h - view.h + margin
        } else {
            return;
        };
        let limit = self.preview.notebook.layout.max_scroll as f32;
        let next = f64::from(next.clamp(0.0, limit));
        if (next - self.preview.notebook.scroll).abs() > 0.01 {
            self.preview.notebook.scroll = next;
            self.request_redraw();
        }
    }

    /// 对正在编辑的单元格执行键位表里的编辑命令 `action`；返回是否已处理。
    ///
    /// 不认识的命令不执行也不报错：调用方对编辑分组的命令一律吞掉，避免落到 JSON 源码上。
    pub(in crate::app) fn notebook_edit_action(&mut self, action: winc_keymap::Action) -> bool {
        use winc_keymap::Action::*;
        if matches!(action, Copy | Cut | Paste) {
            return self.notebook_clipboard_action(action);
        }
        let tab = self.editor.active_tab_width().max(1);
        let markdown = self.preview.notebook.edit.as_ref().is_some_and(|edit| {
            self.active_notebook().is_some_and(|notebook| {
                notebook
                    .cells
                    .get(edit.cell)
                    .is_some_and(|cell| matches!(cell.kind, CellKind::Markdown))
            })
        });
        let changed = {
            let Some(edit) = self.preview.notebook.edit.as_mut() else {
                return false;
            };
            let before = edit.revision();
            match action {
                Undo => {
                    edit.undo();
                }
                Redo => {
                    edit.redo();
                }
                SelectAll => edit.select_all(),
                ToggleComment if markdown => edit.toggle_block_comment("<!--", "-->"),
                ToggleComment => edit.toggle_line_comment("#"),
                ToggleBlockComment if markdown => edit.toggle_block_comment("<!--", "-->"),
                // Python 等没有通用的块注释标记，保持原样（不修改文字）。
                ToggleBlockComment => return true,
                TransformToUppercase => edit.change_case(Case::Upper),
                TransformToLowercase => edit.change_case(Case::Lower),
                TransformToTitlecase => edit.change_case(Case::Title),
                TransformToggleCase => edit.change_case(Case::Toggle),
                ExpandSelection => {
                    edit.expand_selection();
                }
                ShrinkSelection => {
                    edit.shrink_selection();
                }
                TransposeLetters => {
                    edit.transpose_chars();
                }
                SortLinesAscending => {
                    edit.sort_lines(false);
                }
                SortLinesDescending => {
                    edit.sort_lines(true);
                }
                RemoveDuplicateLines => {
                    edit.remove_duplicate_lines();
                }
                RemoveBlankLines => {
                    edit.remove_blank_lines();
                }
                TrimTrailingWhitespace => {
                    edit.trim_trailing_whitespace();
                }
                JumpToBracket => {
                    edit.jump_to_bracket();
                }
                ColumnSelectUp => {
                    edit.column_select(ColumnStep::Up);
                }
                ColumnSelectDown => {
                    edit.column_select(ColumnStep::Down);
                }
                ColumnSelectLeft => {
                    edit.column_select(ColumnStep::Left);
                }
                ColumnSelectRight => {
                    edit.column_select(ColumnStep::Right);
                }
                DeleteLine => edit.delete_line(),
                DeleteAllLeft => edit.delete_to_line_start(),
                DeleteAllRight => edit.delete_to_line_end(),
                MoveLinesUp => edit.move_lines(false),
                MoveLinesDown => edit.move_lines(true),
                CopyLinesUp => edit.copy_lines(false),
                CopyLinesDown => edit.copy_lines(true),
                InsertLineBelow => edit.open_line(true),
                InsertLineAbove => edit.open_line(false),
                JoinLines => edit.join_lines(),
                IndentLines => edit.indent_lines(tab, false),
                OutdentLines => edit.indent_lines(tab, true),
                SelectLine => edit.select_line(),
                AddNextOccurrence => {
                    edit.add_next_occurrence(false);
                }
                SkipToNextOccurrence => {
                    edit.add_next_occurrence(true);
                }
                SelectAllOccurrences | SelectAllMatches => {
                    edit.select_all_occurrences();
                }
                AddCursorAbove => {
                    edit.add_cursor_vertical(true);
                }
                AddCursorBelow => {
                    edit.add_cursor_vertical(false);
                }
                AddCursorsToLineEnds => edit.add_cursors_to_line_ends(),
                CursorUndo => {
                    edit.cursor_undo();
                }
                RemoveSecondaryCursors => {
                    edit.clear_extra_cursors();
                }
                _ => return false,
            }
            edit.revision() != before
        };
        self.notebook_after_edit(changed);
        true
    }

    /// 单元格里的复制、剪切和粘贴：有选区时操作选中的文字，没有选区时复制/剪切整行。
    fn notebook_clipboard_action(&mut self, action: winc_keymap::Action) -> bool {
        match action {
            winc_keymap::Action::Paste => {
                let Some(text) = self.clipboard_text() else {
                    return true;
                };
                if text.is_empty() {
                    return true;
                }
                let whole = self.preview.notebook.edit.as_ref().is_some_and(|edit| {
                    !edit.has_selection() && !edit.has_multi() && self.clipboard.holds_line(&text)
                });
                let changed = {
                    let Some(edit) = self.preview.notebook.edit.as_mut() else {
                        return false;
                    };
                    let before = edit.revision();
                    edit.paste_text(&text, whole);
                    edit.revision() != before
                };
                self.notebook_after_edit(changed);
            }
            winc_keymap::Action::Copy | winc_keymap::Action::Cut => {
                let cut = action == winc_keymap::Action::Cut;
                let (text, whole, changed) = {
                    let Some(edit) = self.preview.notebook.edit.as_mut() else {
                        return false;
                    };
                    let (text, whole) = edit.copy_text();
                    let before = edit.revision();
                    if cut {
                        edit.cut();
                    }
                    (text, whole, edit.revision() != before)
                };
                self.set_clipboard(text, whole);
                self.notebook_after_edit(changed);
            }
            _ => return false,
        }
        true
    }

    /// 命令模式（不在编辑单元格时）的按键：单元格选择、增删、改类型、移动、剪贴板与运行。
    fn notebook_command_key(&mut self, event: &EditorKey, cmd: bool) -> bool {
        let key = event.key;
        let shift = self.pointer.modifiers.shift_key();
        let alt = self.pointer.modifiers.alt_key();
        let Some(notebook) = self.active_notebook() else {
            return false;
        };
        let count = notebook.cells.len();
        if count == 0 {
            return false;
        }

        // 等待第二个 `d`：2 秒内再按 `d` 删除选中的单元格。
        if let Some((pending, at)) = self.preview.notebook.pending_cell_key.take()
            && pending == 'd'
            && at.elapsed() <= std::time::Duration::from_secs(2)
            && !cmd
            && !alt
            && matches!(key, Key::Character(c) if c == "d")
        {
            self.notebook_delete_selected();
            return true;
        }

        if cmd {
            match key {
                Key::Named(NamedKey::Enter) => {
                    if shift {
                        self.notebook_run_all();
                    } else {
                        self.notebook_run_selection(false);
                    }
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("c") => {
                    self.notebook_copy_cells(false);
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("x") => {
                    self.notebook_copy_cells(true);
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("v") => {
                    self.notebook_paste_cells();
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("z") => {
                    self.notebook_undo(shift);
                    return true;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("y") => {
                    self.notebook_undo(true);
                    return true;
                }
                Key::Character(c) if shift && c.eq_ignore_ascii_case("r") => {
                    self.notebook_restart();
                    return true;
                }
                Key::Character(c) if shift && c.eq_ignore_ascii_case("i") => {
                    self.notebook_interrupt();
                    return true;
                }
                _ => return false,
            }
        }

        if alt {
            match key {
                Key::Named(NamedKey::ArrowUp) => {
                    self.notebook_move_cells(-1);
                    return true;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    self.notebook_move_cells(1);
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    self.notebook_run_and_insert_below();
                    return true;
                }
                _ => return false,
            }
        }

        match key {
            Key::Named(NamedKey::ArrowDown) => {
                self.notebook_move_selection(1, shift);
                true
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.notebook_move_selection(-1, shift);
                true
            }
            Key::Named(NamedKey::Enter) if shift => {
                let focus = self.preview.notebook.focus.unwrap_or(0).min(count - 1);
                self.notebook_run(focus, true);
                true
            }
            Key::Named(NamedKey::Enter) => {
                let cell = self.preview.notebook.focus.unwrap_or(0).min(count - 1);
                let len = notebook
                    .cells
                    .get(cell)
                    .map(|c| c.source.len())
                    .unwrap_or(0);
                self.notebook_start_edit(cell, len, false);
                self.request_redraw();
                true
            }
            Key::Named(NamedKey::Escape) => {
                if self.preview.notebook.selected.len() > 1 {
                    let focus = self.preview.notebook.focus;
                    self.notebook_set_focus(focus);
                } else if self.preview.notebook.focus.is_some() {
                    self.notebook_set_focus(None);
                }
                self.preview.notebook.pending_cell_key = None;
                self.request_redraw();
                true
            }
            Key::Named(NamedKey::Delete | NamedKey::Backspace) => {
                self.notebook_delete_selected();
                true
            }
            Key::Character(c) if !shift => {
                match c.as_ref() {
                    "j" => self.notebook_move_selection(1, false),
                    "k" => self.notebook_move_selection(-1, false),
                    "a" => {
                        let at = self
                            .preview
                            .notebook
                            .selected
                            .first()
                            .copied()
                            .or(self.preview.notebook.focus)
                            .unwrap_or(0);
                        self.notebook_insert_cell(at, false);
                    }
                    "b" => {
                        let at = self
                            .preview
                            .notebook
                            .selected
                            .iter()
                            .copied()
                            .max()
                            .or(self.preview.notebook.focus)
                            .map(|cell| cell + 1)
                            .unwrap_or(count);
                        self.notebook_insert_cell(at, false);
                    }
                    "d" => {
                        self.preview.notebook.pending_cell_key =
                            Some(('d', std::time::Instant::now()));
                        self.request_redraw();
                    }
                    "m" => self.notebook_change_cell_kind(true),
                    "y" => self.notebook_change_cell_kind(false),
                    "l" => self.notebook_toggle_line_numbers(false),
                    "x" => self.notebook_copy_cells(true),
                    "c" => self.notebook_copy_cells(false),
                    "v" => self.notebook_paste_cells(),
                    _ => self.request_redraw(),
                }
                true
            }
            Key::Character(c) if shift => {
                if c.eq_ignore_ascii_case("l") {
                    self.notebook_toggle_line_numbers(true);
                } else if c.eq_ignore_ascii_case("j") {
                    self.notebook_move_selection(1, true);
                } else if c.eq_ignore_ascii_case("k") {
                    self.notebook_move_selection(-1, true);
                } else if c.eq_ignore_ascii_case("m") {
                    self.notebook_change_cell_kind(true);
                } else if c.eq_ignore_ascii_case("y") {
                    self.notebook_change_cell_kind(false);
                }
                true
            }
            _ => false,
        }
    }

    /// 处理笔记本视图（只看笔记本时）的按键，包括工具栏列表、单元格编辑、运行和滚动。
    ///
    /// 返回 `true` 表示按键已处理，不再交给编辑区的文本。分栏或当前标签不是笔记本时返回
    /// `false`。
    pub(in crate::app) fn notebook_key(
        &mut self,
        event: &EditorKey,
        stroke: Option<winc_keymap::Stroke>,
        cmd: bool,
    ) -> bool {
        let whole = self.editor.active().is_some_and(|d| {
            d.preview_kind() == Some(PreviewKind::Notebook)
                && !d.shows_text()
                && d.notebook.as_ref().is_some_and(|v| v.notebook().is_some())
        });
        if !whole {
            return false;
        }
        let key = event.key;
        let shift = self.pointer.modifiers.shift_key();

        // 解释器列表打开时，上下选择，回车确定，Esc 关闭；其他键只关闭列表，不再落到单元格操作。
        if let Some(selected) = self.preview.notebook.kernel.picker {
            let count = self.preview.notebook.kernel.runtimes.len();
            match key {
                Key::Named(NamedKey::Escape) => {
                    self.preview.notebook.kernel.picker = None;
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::ArrowDown) if count > 0 => {
                    self.preview.notebook.kernel.picker = Some((selected + 1) % count);
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::ArrowUp) if count > 0 => {
                    self.preview.notebook.kernel.picker = Some((selected + count - 1) % count);
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter) if count > 0 => {
                    self.notebook_pick_runtime(selected);
                    return true;
                }
                _ => {
                    self.preview.notebook.kernel.picker = None;
                    self.request_redraw();
                    return true;
                }
            }
        }

        // 正在编辑单元格：先处理单元格专用的按键，再按当前键位预设分派编辑命令，
        // 没有绑定的组合键走兜底，不让组合键落到下面的 JSON 文本上。
        if self.preview.notebook.edit.is_some() {
            // 查找条开着时 `Esc` 先关闭查找条，之后才轮到收起选区、结束编辑。
            if matches!(key, Key::Named(NamedKey::Escape)) && self.bars.find.open {
                self.close_search();
                return true;
            }
            // 两步组合键：第二段是编辑命令时在单元格里执行并结束等待，其余交给快捷键层处理。
            if self.input.pending_chord.is_some() {
                let second = self.pending_stroke().zip(stroke).map(|(first, second)| {
                    winc_keymap::lookup(
                        &winc_keymap::current(),
                        second,
                        Some(first),
                        self.key_context(),
                    )
                });
                if let Some(Lookup::Run(actions)) = second
                    && let Some(&action) = actions
                        .iter()
                        .find(|action| action.group() == winc_keymap::Group::Edit)
                {
                    self.input.pending_chord = None;
                    self.request_redraw();
                    self.notebook_edit_action(action);
                    return true;
                }
                return false;
            }
            // `Ctrl+S`：提交单元格修改后交给保存命令。
            if cmd && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("s")) {
                self.notebook_commit_edit();
                return false;
            }
            // `Ctrl+Enter`：提交修改并运行这一格。
            if cmd && matches!(key, Key::Named(NamedKey::Enter)) {
                if let Some(cell) = self.preview.notebook.edit.as_ref().map(|edit| edit.cell) {
                    self.notebook_commit_edit();
                    self.notebook_run(cell, false);
                }
                return true;
            }
            // 回车、Esc、Tab 始终由单元格自己处理（`Shift+Enter` 仍是运行并进入下一格）。
            let own_key = matches!(
                key,
                Key::Named(NamedKey::Enter | NamedKey::Escape | NamedKey::Tab)
            );
            if !own_key && let Some(stroke) = stroke {
                match winc_keymap::lookup(&winc_keymap::current(), stroke, None, self.key_context())
                {
                    // 两步组合键的第一段：交给快捷键层开始等待第二段。
                    Lookup::Chord => return false,
                    Lookup::Run(actions) => {
                        if let Some(&action) = actions
                            .iter()
                            .find(|action| action.group() == winc_keymap::Group::Edit)
                        {
                            // 编辑分组里尚未支持的命令也吞掉，避免改动看不到的 JSON 源码。
                            self.notebook_edit_action(action);
                            return true;
                        }
                        // 保存、查找、关闭标签等全局或查找命令交给快捷键层。
                        return false;
                    }
                    Lookup::None => {}
                }
            }
            if cmd {
                // 键位表里没有的组合键兜底：按词删除与移动、单元格首尾、撤销重做、全选、剪贴板。
                let mut changed = false;
                if let Some(edit) = self.preview.notebook.edit.as_mut() {
                    let before = edit.revision();
                    match key {
                        Key::Character(c) if c.eq_ignore_ascii_case("z") => {
                            if shift {
                                edit.redo();
                            } else {
                                edit.undo();
                            }
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("y") => {
                            edit.redo();
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("a") => edit.select_all(),
                        Key::Character(c) if c.eq_ignore_ascii_case("c") => {}
                        Key::Named(NamedKey::Backspace) => edit.backspace_with(true),
                        Key::Named(NamedKey::Delete) => edit.delete_with(true),
                        Key::Named(NamedKey::ArrowLeft) => edit.word_left(shift),
                        Key::Named(NamedKey::ArrowRight) => edit.word_right(shift),
                        Key::Named(NamedKey::Home) => edit.doc_start(shift),
                        Key::Named(NamedKey::End) => edit.doc_end(shift),
                        _ => {}
                    }
                    changed = edit.revision() != before;
                }
                if let Key::Character(c) = key {
                    if c.eq_ignore_ascii_case("c") {
                        self.notebook_edit_action(winc_keymap::Action::Copy);
                    } else if c.eq_ignore_ascii_case("x") {
                        self.notebook_edit_action(winc_keymap::Action::Cut);
                    } else if c.eq_ignore_ascii_case("v") {
                        self.notebook_edit_action(winc_keymap::Action::Paste);
                    }
                }
                self.notebook_after_edit(changed);
                if !changed {
                    self.notebook_ensure_caret_visible();
                }
                return true;
            }
            let mut changed = false;
            let mut finish = false;
            let mut run = None;
            let tab = self.editor.active_tab_width();
            let page = self.page_lines();
            let word = cfg!(target_os = "macos") && self.pointer.modifiers.alt_key();
            let pairs = self.config.auto_pairs;
            if let Some(edit) = self.preview.notebook.edit.as_mut() {
                let before = edit.revision();
                match key {
                    Key::Named(NamedKey::Escape) => {
                        if edit.has_multi() {
                            edit.clear_extra_cursors();
                        } else if edit.has_selection() {
                            let caret = edit.caret;
                            edit.move_to(caret, false);
                        } else {
                            finish = true;
                        }
                    }
                    // `Shift+Enter`：提交修改并运行这一格，焦点移到下一格。
                    Key::Named(NamedKey::Enter) if shift => {
                        finish = true;
                        run = Some((edit.cell, true));
                    }
                    Key::Named(NamedKey::Enter) => {
                        edit.newline(tab, true);
                    }
                    Key::Named(NamedKey::Tab) => {
                        if shift {
                            edit.indent_lines(tab, true);
                        } else if edit.has_selection() {
                            edit.indent_lines(tab, false);
                        } else {
                            edit.indent_at_caret(tab);
                        }
                    }
                    Key::Named(NamedKey::Backspace) => edit.backspace_with(word),
                    Key::Named(NamedKey::Delete) => edit.delete_with(word),
                    Key::Named(NamedKey::ArrowLeft) if word => edit.word_left(shift),
                    Key::Named(NamedKey::ArrowRight) if word => edit.word_right(shift),
                    Key::Named(NamedKey::ArrowLeft) => edit.left(shift),
                    Key::Named(NamedKey::ArrowRight) => edit.right(shift),
                    Key::Named(NamedKey::ArrowUp) => edit.up(shift),
                    Key::Named(NamedKey::ArrowDown) => edit.down(shift),
                    Key::Named(NamedKey::Home) => edit.home(shift),
                    Key::Named(NamedKey::End) => {
                        let (line, _) = edit.line_col(edit.caret);
                        let at = edit.line_end(line);
                        edit.move_to(at, shift);
                    }
                    Key::Named(NamedKey::PageUp) => edit.page(page, false, shift),
                    Key::Named(NamedKey::PageDown) => edit.page(page, true, shift),
                    Key::Character(_) | Key::Named(_) => {
                        if let Some(text) = event.text
                            && !text.is_empty()
                            && !text.chars().any(char::is_control)
                        {
                            edit.insert_auto(text, pairs);
                        }
                    }
                    _ => {}
                }
                changed = edit.revision() != before;
            }
            if finish {
                self.notebook_commit_edit();
                if let Some((cell, advance)) = run {
                    self.notebook_run(cell, advance);
                }
            } else if changed {
                self.notebook_after_edit(true);
            } else {
                self.notebook_ensure_caret_visible();
                self.request_redraw();
            }
            return true;
        }

        // 处于命令模式：处理 J/K、A/B、dd、M/Y、L、剪贴板、Alt+方向键和运行快捷键。
        if self.notebook_command_key(event, cmd) {
            return true;
        }
        let shift = self.pointer.modifiers.shift_key();

        // 方向键和翻页滚动。
        let step = self.fonts.line_height * 2.0;
        let page = (self.preview.notebook.layout.area.h * 0.9).max(step);
        let back = shift;
        let y = self.preview.notebook.scroll as f32;
        let small = matches!(key, Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown)) && !cmd;
        let to = match key {
            Key::Named(NamedKey::ArrowUp) if cmd => 0.0,
            Key::Named(NamedKey::ArrowDown) if cmd => f32::MAX,
            Key::Named(NamedKey::ArrowUp) => y - step,
            Key::Named(NamedKey::ArrowDown) => y + step,
            Key::Named(NamedKey::PageUp) => y - page,
            Key::Named(NamedKey::PageDown) => y + page,
            Key::Named(NamedKey::Space) if back => y - page,
            Key::Named(NamedKey::Space) => y + page,
            Key::Character(c) if c == " " && back => y - page,
            Key::Character(c) if c == " " => y + page,
            Key::Named(NamedKey::Home) => 0.0,
            Key::Named(NamedKey::End) => f32::MAX,
            _ => return false,
        };
        if small {
            self.set_pane_scroll(ScrollTarget::Notebook, to);
        } else {
            self.glide_pane_to(ScrollTarget::Notebook, to);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_working_dir_is_notebook_folder() {
        // 笔记本在子目录时，内核工作目录必须是笔记本所在目录（相对路径如 ../data/...）。
        let root = PathBuf::from("/work/project");
        let notebook_dir = root.join("notebooks");
        assert_eq!(
            kernel_working_dir(Some(root.clone()), Some(notebook_dir.clone())),
            Some(notebook_dir)
        );
        // 创建 .venv 仍用项目根目录。
        assert_eq!(
            project_root(Some(root.clone()), Some(root.join("notebooks"))),
            Some(root)
        );
        // 没有文件路径时退回工作区根目录。
        let root = PathBuf::from("/work/project2");
        assert_eq!(kernel_working_dir(Some(root.clone()), None), Some(root));
        assert_eq!(kernel_working_dir(None, None), None);
    }

    #[test]
    fn run_all_queue_preserves_running_and_existing_requests() {
        let mut session = KernelSession::default();
        session.running = Some(RunningCell {
            cell: 1,
            id: 1,
            outputs: Vec::new(),
            count: None,
        });
        session.queue = VecDeque::from([2]);

        App::notebook_queue_run_all(&mut session, &[0, 1, 2, 3, 3]);
        assert_eq!(
            session.queue.iter().copied().collect::<Vec<_>>(),
            vec![2, 0, 3]
        );
    }
}
