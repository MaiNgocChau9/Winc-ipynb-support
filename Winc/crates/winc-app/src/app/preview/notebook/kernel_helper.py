"""Winc 笔记本内核桥。

由 winc 用选定的 Python 解释器启动（`python -u <本文件>`），通过标准输入、输出接一组按行分隔的
JSON 消息，在中间转发真正的 Jupyter 内核（ipykernel）的消息：

输入（每行一个 JSON 对象）：

- `{"op": "execute", "id": 1, "code": "..."}`：执行一格，`id` 由调用方给出；
- `{"op": "interrupt"}`：中断正在执行的格；
- `{"op": "shutdown"}`：关闭内核并退出。

输出（每行一个 JSON 对象）：

- `{"type": "ready", "version": "3.11.9", "kernel": "python3"}`：内核已就绪；
- `{"type": "started", "id": 1, "execution_count": 2}`；
- `{"type": "stream", "name": "stdout", "text": "..."}`；
- `{"type": "display", "result": false, "data": {...}, "metadata": {...}, "execution_count": null}`；
- `{"type": "error", "ename": "...", "evalue": "...", "traceback": [...]}`；
- `{"type": "done", "id": 1, "execution_count": 2}`；
- `{"type": "fatal", "message": "..."}`：内核无法启动或通信中断。
"""

import json
import os
import queue
import sys
import threading
import traceback


def send(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def read_ops(ops):
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            ops.put(json.loads(line))
        except ValueError:
            continue
    ops.put(None)


def main():
    try:
        sys.stdin.reconfigure(encoding="utf-8")
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    except AttributeError:
        pass

    from jupyter_client import KernelManager

    ops = queue.Queue()
    threading.Thread(target=read_ops, args=(ops,), daemon=True).start()

    env = os.environ.copy()
    bindir = os.path.dirname(sys.executable)
    if bindir:
        env["PATH"] = bindir + os.pathsep + env.get("PATH", "")

    # 笔记本所在目录：内核从这个目录启动，相对路径（如 Path("./data.csv")）才能找到文件。
    cwd = None
    if len(sys.argv) > 1 and os.path.isdir(sys.argv[1]):
        cwd = sys.argv[1]

    km = KernelManager(kernel_name="python3")
    try:
        km.start_kernel(env=env, cwd=cwd)
        kc = km.client()
        kc.start_channels()
        kc.wait_for_ready(timeout=60)
    except Exception as error:  # noqa: BLE001 - 启动失败的原因原样交给调用方
        send({"type": "fatal", "message": f"{type(error).__name__}: {error}"})
        return

    version = None
    try:
        reply = kc.kernel_info(reply=True, timeout=15)
        info = reply.get("content", {}).get("language_info", {})
        version = info.get("version")
    except Exception:  # noqa: BLE001 - 版本号只是说明，取不到不影响执行
        version = None
    send({"type": "ready", "version": version, "kernel": km.kernel_name})

    def stop_kernel():
        try:
            km.shutdown_kernel(now=True)
        except Exception:  # noqa: BLE001 - 内核已经退出时关闭会失败
            pass

    jobs = []
    stop = False
    while not stop:
        # 没有要执行的格：等下一格（或关闭）。内核空闲时一直留在这里。
        while not jobs and not stop:
            try:
                op = ops.get(timeout=0.1)
            except queue.Empty:
                continue
            if op is None:
                stop = True
            elif isinstance(op, dict):
                name = op.get("op")
                if name == "shutdown":
                    stop = True
                elif name == "interrupt":
                    try:
                        km.interrupt_kernel()
                    except Exception:  # noqa: BLE001 - 内核已经退出时中断会失败
                        pass
                elif name == "execute":
                    jobs.append(op)
        if not jobs or stop:
            break
        job = jobs.pop(0)
        job_id = job.get("id")
        code = job.get("code") or ""
        try:
            msg_id = kc.execute(code, store_history=True)
        except Exception as error:  # noqa: BLE001
            send({"type": "fatal", "message": f"{type(error).__name__}: {error}"})
            break
        count = None
        while True:
            try:
                msg = kc.get_iopub_msg(timeout=0.1)
            except queue.Empty:
                try:
                    op = ops.get_nowait()
                except queue.Empty:
                    continue
                if op is None:
                    stop = True
                elif isinstance(op, dict):
                    name = op.get("op")
                    if name == "interrupt":
                        try:
                            km.interrupt_kernel()
                        except Exception:  # noqa: BLE001
                            pass
                    elif name == "execute":
                        jobs.append(op)
                    elif name == "shutdown":
                        stop = True
                        # 正在执行时也立即关掉内核，不等这一格结束。
                        stop_kernel()
                        break
                continue
            if msg.get("parent_header", {}).get("msg_id") != msg_id:
                continue
            kind = msg.get("msg_type")
            content = msg.get("content", {})
            if kind == "status":
                if content.get("execution_state") == "idle":
                    break
            elif kind == "stream":
                send(
                    {
                        "type": "stream",
                        "id": job_id,
                        "name": content.get("name", "stdout"),
                        "text": content.get("text", ""),
                    }
                )
            elif kind in ("display_data", "execute_result"):
                if content.get("execution_count") is not None:
                    count = content["execution_count"]
                send(
                    {
                        "type": "display",
                        "id": job_id,
                        "result": kind == "execute_result",
                        "data": content.get("data", {}),
                        "metadata": content.get("metadata", {}),
                        "execution_count": content.get("execution_count"),
                    }
                )
            elif kind == "error":
                send(
                    {
                        "type": "error",
                        "id": job_id,
                        "ename": content.get("ename", ""),
                        "evalue": content.get("evalue", ""),
                        "traceback": content.get("traceback", []),
                    }
                )
            elif kind == "clear_output":
                send({"type": "clear", "id": job_id})
        if stop:
            break
        try:
            reply = kc.get_shell_msg(timeout=5)
            count = reply.get("content", {}).get("execution_count", count)
        except Exception:  # noqa: BLE001 - 拿不到序号时用显示结果里的
            pass
        send({"type": "done", "id": job_id, "execution_count": count})

    try:
        kc.stop_channels()
    except Exception:  # noqa: BLE001
        pass
    stop_kernel()


if __name__ == "__main__":
    try:
        main()
    except Exception:  # noqa: BLE001 - 崩溃时让调用方知道原因
        send({"type": "fatal", "message": traceback.format_exc(limit=3)})
