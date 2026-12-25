//! 运行笔记本代码用的 Jupyter 内核：找出可用的 Python 解释器，用选定的解释器启动
//! `kernel_helper.py`，编辑区与内核之间的消息按行分隔的 JSON 收发。
//!
//! 内核本身（ipykernel）由 [`KERNEL_HELPER`] 在选定的解释器中启动，Rust 这边不处理 ZMQ：helper
//! 把 iopub、shell 通道上的消息整理成简单的事件，界面据此更新单元格的输出。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use winc_config::Json;
use winc_notebook::{MimeBundle, StreamName};

/// 内核桥的源码（见文件开头的说明）。
const KERNEL_HELPER: &str = include_str!("kernel_helper.py");

/// 一个可以运行笔记本的解释器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Runtime {
    /// 解释器的可执行文件。
    pub(crate) python: PathBuf,
    /// 列表里显示的名字，例如 `Python 3.11.9`。
    pub(crate) title: String,
    /// 名字后面淡色写出的说明，例如环境的目录。
    pub(crate) detail: String,
}

impl Runtime {
    /// 用解释器 `python` 构造；`env` 是环境的说明。
    pub(crate) fn new(python: PathBuf, version: Option<&str>, detail: impl Into<String>) -> Self {
        let title = match version {
            Some(version) => format!("Python {version}"),
            None => "Python".to_owned(),
        };
        Self {
            python,
            title,
            detail: detail.into(),
        }
    }
}

/// 内核送来的一条事件。
#[derive(Debug)]
pub(crate) enum KernelEvent {
    /// 内核已启动，`version` 是内核解释器的版本号。
    Ready { version: Option<String> },
    /// 一格开始执行。
    Started {
        id: u64,
        execution_count: Option<i64>,
    },
    /// 流输出（`id` 是产生它的执行请求编号）。
    Stream {
        id: u64,
        name: StreamName,
        text: String,
    },
    /// 一条显示数据；`result` 为真时是这一格的显示结果（`execute_result`）。
    Display {
        id: u64,
        result: bool,
        data: MimeBundle,
        metadata: Json,
        execution_count: Option<i64>,
    },
    /// 一条错误（异常回溯）。
    Error {
        id: u64,
        ename: String,
        evalue: String,
        traceback: Vec<String>,
    },
    /// 清空这一格的输出（`clear_output`）。
    Clear { id: u64 },
    /// 一格执行结束。
    Done {
        id: u64,
        execution_count: Option<i64>,
    },
    /// 内核无法启动或中途出错；之后进程会退出。
    Fatal(String),
    /// 内核进程退出。
    Exited,
}

/// 与一个内核进程的连接。
pub(crate) struct KernelClient {
    /// 内核进程（helper）。
    child: Child,
    /// 发给 helper 的标准输入（按行 JSON）。
    stdin: ChildStdin,
    /// helper 送来的事件。
    events: mpsc::Receiver<KernelEvent>,
    /// helper 的标准错误输出中最后几行，出错时显示。
    errors: Arc<Mutex<VecDeque<String>>>,
    /// 内核报告的解释器版本。
    pub(crate) version: Option<String>,
    /// 最近一次执行请求的编号。
    next_id: u64,
    /// 是否需要把内核进程关掉（[`Drop`] 中执行）。
    ended: bool,
    /// helper 脚本的临时文件；关闭时删掉。
    script: PathBuf,
}

impl KernelClient {
    /// 用解释器 `runtime` 启动内核；失败时返回说明原因的文字。
    ///
    /// `wake` 不为空时，内核送来消息后用它唤醒事件循环重绘。
    pub(crate) fn start(
        runtime: Runtime,
        wake: Option<crate::winc::WindowProxy>,
        cwd: Option<PathBuf>,
    ) -> Result<Self, String> {
        let script = helper_script()?;
        let mut command = Command::new(&runtime.python);
        command.arg("-u").arg(&script);
        if let Some(cwd) = cwd {
            command.arg(cwd);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Windows 上不为此打开控制台窗口。
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                remove_script(&script);
                return Err(format!("{}: {error}", runtime.python.display()));
            }
        };
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "cannot write to the kernel".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "cannot read from the kernel".to_owned())?;
        let errors = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            let errors = Arc::clone(&errors);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    // 内核自己的日志不显示，只在出错时取最后几行。
                    eprintln!("winc: notebook kernel: {line}");
                    let mut errors = errors.lock().unwrap_or_else(|e| e.into_inner());
                    errors.push_back(line);
                    if errors.len() > 20 {
                        errors.pop_front();
                    }
                }
            });
        }
        let (sender, events) = mpsc::channel();
        let proxy = wake;
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let Some(event) = parse_event(&line) else {
                    continue;
                };
                let stop = matches!(event, KernelEvent::Fatal(_) | KernelEvent::Exited);
                if sender.send(event).is_err() {
                    return;
                }
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(crate::app::UserEvent::ImageReady);
                }
                if stop {
                    return;
                }
            }
            let _ = sender.send(KernelEvent::Exited);
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(crate::app::UserEvent::ImageReady);
            }
        });
        Ok(Self {
            child,
            stdin,
            events,
            errors,
            version: None,
            next_id: 0,
            ended: false,
            script,
        })
    }

    /// 取走已经送来的一条事件。
    pub(crate) fn try_recv(&self) -> Option<KernelEvent> {
        self.events.try_recv().ok()
    }

    /// 标准错误输出的最后几行，出错时提示用。
    pub(crate) fn error_tail(&self) -> String {
        let errors = self.errors.lock().unwrap_or_else(|e| e.into_inner());
        errors
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .cloned()
            .unwrap_or_default()
    }

    /// 执行一格，返回请求编号。
    pub(crate) fn execute(&mut self, code: &str) -> Option<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let message = Json::object([
            ("op", Json::String("execute".to_owned())),
            ("id", Json::Number(id as f64)),
            ("code", Json::String(code.to_owned())),
        ]);
        self.send(&message.compact()).then_some(id)
    }

    /// 中断正在执行的那一格，内核保持运行。
    pub(crate) fn interrupt(&mut self) -> bool {
        let message = Json::object([("op", Json::String("interrupt".to_owned()))]);
        self.send(&message.compact())
    }

    /// 关掉内核进程：先让 helper 关闭它启动的 ipykernel，等 helper 退出；超时再强制结束。
    pub(crate) fn shutdown(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        let message = Json::object([("op", Json::String("shutdown".to_owned()))]);
        // `send` 在 `ended` 后拒绝写入，这里直接发给 helper。
        let _ = self
            .stdin
            .write_all(message.compact().as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush());
        // helper 关闭内核要一点时间；不等太久，超时就强制结束 helper。
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        remove_script(&self.script);
    }

    /// 写一行消息给 helper。
    fn send(&mut self, line: &str) -> bool {
        if self.ended {
            return false;
        }
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .is_ok()
    }
}

impl Drop for KernelClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 把 helper 的脚本写到临时目录，返回路径。
///
/// 脚本随程序一起编译进来；每次启动时覆盖写入，升级后立即用新的版本。写入失败时返回说明原因的
/// 文字。
#[allow(
    clippy::disallowed_methods,
    reason = "helper 脚本和它启动的内核都在本机运行，临时目录也在本机"
)]
fn helper_script() -> Result<PathBuf, String> {
    // 每个内核单独一个文件，删掉时不会影响同一进程里其他窗口的内核。
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "winc-notebook-kernel-{}-{serial}.py",
        std::process::id()
    ));
    std::fs::write(&path, KERNEL_HELPER).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

/// 删除 helper 的临时脚本；失败时忽略（例如文件已被清理）。
#[allow(
    clippy::disallowed_methods,
    reason = "helper 脚本在本机临时目录，由本进程创建"
)]
fn remove_script(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// 把 helper 送来的一行 JSON 变成事件；不认识的类型返回 `None`。
fn parse_event(line: &str) -> Option<KernelEvent> {
    let value = Json::parse(line)?;
    let kind = value.get("type")?.as_str()?;
    let count = |value: &Json| {
        value
            .get("execution_count")
            .and_then(Json::as_number)
            .map(|n| n as i64)
    };
    Some(match kind {
        "ready" => KernelEvent::Ready {
            version: value
                .get("version")
                .and_then(Json::as_str)
                .map(str::to_owned),
        },
        "started" => KernelEvent::Started {
            id: value.get("id").and_then(Json::as_number)? as u64,
            execution_count: count(&value),
        },
        "stream" => {
            let name = value.get("name").and_then(Json::as_str).unwrap_or("stdout");
            KernelEvent::Stream {
                id: value.get("id").and_then(Json::as_number)? as u64,
                name: StreamName::parse(name),
                text: value.get("text").and_then(Json::as_str)?.to_owned(),
            }
        }
        "display" => {
            let data = value.get("data")?.as_object()?;
            KernelEvent::Display {
                id: value.get("id").and_then(Json::as_number)? as u64,
                result: value.get("result").and_then(Json::as_bool).unwrap_or(false),
                data: MimeBundle::from(data.clone()),
                metadata: value.get("metadata").cloned().unwrap_or(Json::Null),
                execution_count: count(&value),
            }
        }
        "error" => KernelEvent::Error {
            id: value.get("id").and_then(Json::as_number)? as u64,
            ename: value
                .get("ename")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            evalue: value
                .get("evalue")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            traceback: value
                .get("traceback")
                .and_then(Json::as_array)
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(|line| line.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        },
        "clear" => KernelEvent::Clear {
            id: value.get("id").and_then(Json::as_number)? as u64,
        },
        "done" => KernelEvent::Done {
            id: value.get("id").and_then(Json::as_number)? as u64,
            execution_count: count(&value),
        },
        "fatal" => KernelEvent::Fatal(
            value
                .get("message")
                .and_then(Json::as_str)
                .unwrap_or("the kernel failed")
                .to_owned(),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_events_keep_execution_id() {
        assert!(matches!(
            parse_event(r#"{"type":"stream","id":7,"name":"stdout","text":"hi"}"#),
            Some(KernelEvent::Stream { id: 7, .. })
        ));
        assert!(matches!(
            parse_event(r#"{"type":"display","id":8,"result":false,"data":{},"metadata":{}}"#),
            Some(KernelEvent::Display { id: 8, .. })
        ));
        assert!(matches!(
            parse_event(r#"{"type":"error","id":9,"ename":"E","evalue":"x","traceback":[]}"#),
            Some(KernelEvent::Error { id: 9, .. })
        ));
        assert!(matches!(
            parse_event(r#"{"type":"clear","id":10}"#),
            Some(KernelEvent::Clear { id: 10 })
        ));
        // 旧格式没有执行编号的事件不再接收，避免把旧输出塞给新的格。
        assert!(parse_event(r#"{"type":"stream","name":"stdout","text":"hi"}"#).is_none());
    }
}
