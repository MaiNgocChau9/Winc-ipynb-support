<p align="center">
  <img src="./crates/winc-app/assets/icon.svg" alt="Winc" width="128" />
</p>

<h1 align="center">Winc — Notebook <code>.ipynb</code></h1>

<p align="center">
  Trình soạn thảo desktop nhẹ, nhanh, viết bằng Rust — bản fork bổ sung và tối ưu trải nghiệm Jupyter Notebook.
</p>

<p align="center">
  <a href="https://github.com/MaiNgocChau9/Winc-ipynb-support/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/MaiNgocChau9/Winc-ipynb-support?label=release" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.99.1-b7410e" />
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-555" />
</p>

> Dự án được phát triển dựa trên [Winc](https://github.com/DEEIX-AI/Winc) của DEEIX AI. Bản fork này tập trung vào hỗ trợ chỉnh sửa và chạy Jupyter Notebook (`.ipynb`) mượt mà ngay trong trình soạn thảo.

## Giới thiệu

Đây là bản fork của **Winc** với trọng tâm là làm cho file `.ipynb` trở thành công dân hạng nhất: mở trực tiếp dưới dạng notebook, sửa từng cell, chạy code bằng kernel Python, xem output phong phú và thao tác bàn phím tương tự các notebook editor phổ biến.

Winc gốc vốn được thiết kế để khởi động nhanh, ngốn ít RAM và phản hồi tức thì khi gõ hay cuộn. Bản fork kế thừa toàn bộ nền tảng đó và bổ sung động cơ notebook riêng (crate `winc-notebook` cùng phần giao diện trong `winc-app`).

## Tính năng Notebook

| Nhóm | Khả năng |
| --- | --- |
| Mở và hiển thị | Mở file `.ipynb` (nbformat v4) dưới dạng giao diện notebook; tách rõ cell code/Markdown, số thứ tự thực thi `[n]`, trạng thái đang chạy/thành công/lỗi |
| Chỉnh sửa cell | Sửa trực tiếp source trong cell với undo/redo, chọn nhiều dòng, nhiều con trỏ, IME tiếng Việt/Trung/Nhật, auto-pairs, comment dòng/khối, di chuyển dòng, copy/cut/paste |
| Markdown | Render Markdown (kể cả công thức, bảng, hình ảnh đính kèm…) trong cell; click chọn cell, double-click để vào chế độ sửa source |
| Quản lý cell | Thêm cell code/Markdown, di chuyển lên/xuống, xoá, chọn một hoặc nhiều cell bằng `Shift`/`Ctrl` + click hoặc phím mũi tên |
| Kernel Python | Chọn Python/kernel từ thanh công cụ, tạo nhanh môi trường ảo `.venv`, chạy một cell, chạy tất cả, dừng, khởi động lại kernel |
| Output | Hiển thị text có màu ANSI, JSON, Markdown, HTML và ảnh; cuộn output dài bằng chuột/thanh cuộn, thu gọn/mở rộng output, xoá output từng cell hoặc toàn bộ |
| Tìm kiếm | Tìm và thay thế trong notebook, lọc theo source/markdown/output, hỗ trợ biểu thức chính quy |
| Giao diện | Tooltip đồng bộ với hệ thống tooltip chung; nút chạy đổi icon theo trạng thái; không có vùng hover xám thừa khi rê chuột vào cell |

> Trạng thái và nhật ký sửa lỗi notebook được ghi lại trong [`docs/notebook-bugfix-log.md`](./docs/notebook-bugfix-log.md), kế hoạch phát triển trong [`plan.md`](./plan.md) và [`docs/notebook-editing-plan.md`](./docs/notebook-editing-plan.md).

## Tính năng kế thừa từ Winc

| Nhóm | Khả năng |
| --- | --- |
| Soạn thảo | Nhiều con trỏ, tìm/thay thế, chia đôi khung, gõ tiếng Việt qua IME, cuộn mượt với file lớn, chọn màu tương tác, chế độ Vim |
| Cú pháp | Tô màu cho các ngôn ngữ lập trình, markup, dữ liệu và cấu hình phổ biến; go-to-definition và find usages nhẹ |
| LSP | Gợi ý, hover, chẩn đoán lỗi, inlay hints, go-to-definition, find references, rename và code actions |
| Định dạng | Định dạng cả file bằng rustfmt, Prettier, Black, Ruff, gofmt và các công cụ ngoài khác |
| Xem trước | Markdown có outline/toán/Mermaid, ảnh, SVG, PDF, LaTeX, tài liệu Word và bảng tính |
| Git | Nhiều repo, worktree, diff cạnh nhau, staging theo dòng/checkbox, commit, push, commit graph và blame |
| Dự án | Cây file, quick open, tìm kiếm theo `.gitignore` và `files.exclude` |
| Terminal | Terminal tích hợp, chia khung, nhóm tab, tự nhận môi trường Python của dự án và cấu hình chạy trong `.winc/run.json` |
| Remote | SSH remote để sửa, tìm kiếm, định dạng, dùng Git và mở terminal trên host Linux/macOS/Windows; mở thư mục trong WSL trên Windows |
| Giao diện | Giao diện sáng/tối, theme JSON tuỳ chỉnh, tiếng Anh/Trung giản thể/Trung phồn thể |

## Tải và cài đặt

### Windows (x64)

Tải bản cài đặt mới nhất tại [GitHub Releases](https://github.com/MaiNgocChau9/Winc-ipynb-support/releases/latest):

- File: `Winc-<phiên bản>-windows-x64-setup.exe` (bản mới nhất: **v0.3.1031**)
- Chạy file setup và làm theo hướng dẫn.
- Bản cài đặt theo người dùng vào `%LOCALAPPDATA%\Programs\winc`, tạo shortcut trong Start Menu và mục gỡ cài đặt trong Windows Settings.
- Bản phát hành hiện **chưa được ký số**, nên Windows SmartScreen có thể cảnh báo. Chọn **More info → Run anyway** nếu tin tưởng nguồn tải.

### Các nền tảng khác

Phần lõi Winc hỗ trợ macOS, Linux và Windows. Bản fork này được build và phát hành chủ yếu cho Windows x64; nếu cần các nền tảng khác, có thể tự build từ mã nguồn bên dưới.

## Build từ mã nguồn

Yêu cầu:

- Rust toolchain **1.99.1** (được chỉ định sẵn trong [`rust-toolchain.toml`](./rust-toolchain.toml))
- Windows: MSVC Build Tools
- Linux/macOS: các thư viện phát triển cơ bản của hệ điều hành

```bash
# Build bản debug để chạy thử
cargo build --locked -p winc
./target/debug/winc            # Windows: .\target\debug\winc.exe

# Build bản release
cargo build --release --locked -p winc
./target/release/winc          # Windows: .\target\release\winc.exe

# Mở sẵn một file hoặc thư mục
cargo run --release --locked -p winc -- path/to/notebook.ipynb
```

Nếu máy ít RAM/CPU, nên giới hạn số job biên dịch và tắt debug info khi build cục bộ:

```powershell
$env:CARGO_BUILD_JOBS = "2"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
cargo build --locked -p winc
```

Chỉ cần kiểm tra lỗi biên dịch nhanh mà không tạo file chạy:

```bash
cargo check --locked -p winc-app --lib
```

## Kiểm thử

```bash
# Toàn bộ test của winc-app (gồm test notebook)
cargo test --locked -p winc-app --lib

# Chỉ test notebook
cargo test --locked -p winc-app --lib app::snapshot::notebook

# Kiểm tra định dạng và clippy
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

## Cấu trúc kho mã

| Crate / thư mục | Nhiệm vụ |
| --- | --- |
| `winc-notebook` | Mô hình hóa notebook `.ipynb`, đọc/ghi nbformat, output, ảnh và tiện ích notebook |
| `winc-core` | Văn bản, chỉnh sửa, undo, diff, độc lập với giao diện |
| `winc-editor` | Logic editor: tài liệu, cây file, Git, định dạng |
| `winc-syntax` | Tô màu cú pháp và định nghĩa ngôn ngữ |
| `winc-search` | Tìm kiếm dự án, lọc theo `.gitignore`/`files.exclude` |
| `winc-lsp` | Client và quản lý vòng đời Language Server |
| `winc-preview` | Xem trước ảnh, SVG, Markdown, PDF, Word, bảng tính |
| `winc-typeset` | Dàn trang Markdown |
| `winc-pty` | Giả lập terminal và tiến trình pty |
| `winc-backend` | Truy cập file cục bộ và remote |
| `winc-config` | Đọc/ghi cấu hình và trạng thái |
| `winc-i18n` | Chuỗi giao diện (Fluent) |
| `winc-version` | Phiên bản sản phẩm, đọc từ file `VERSION` |
| `winc-app` | Ứng dụng: cửa sổ, sự kiện, giao diện, notebook UI |
| `winc` | Điểm khởi chạy của file thực thi |
| `xtask` | Tự động hoá phát triển: test, benchmark, icons, đóng gói |

Tài liệu nội bộ thêm:

- [`docs/notebook-bugfix-log.md`](./docs/notebook-bugfix-log.md) — nhật ký lỗi và cách sửa notebook
- [`docs/notebook-editing-plan.md`](./docs/notebook-editing-plan.md) — kế hoạch nâng cấp chỉnh sửa notebook
- [`docs/notebook-vscode-reference.md`](./docs/notebook-vscode-reference.md) — đối chiếu hành vi với VS Code
- [`release/README.md`](./release/README.md) — quy trình phát hành gốc của Winc

## Góp ý và báo lỗi

Vui lòng mở issue tại [MaiNgocChau9/Winc-ipynb-support Issues](https://github.com/MaiNgocChau9/Winc-ipynb-support/issues), kèm:

- Phiên bản đang dùng (`VERSION` hoặc tên file setup)
- File `.ipynb` mẫu tối giản tái hiện lỗi (nếu có)
- Các bước thực hiện và kết quả mong đợi

Nếu lỗi nằm ở phần lõi không liên quan notebook, có thể tham khảo thêm kho gốc [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc).

## Giấy phép và ghi công

- Phát hành theo [GNU General Public License v3](./LICENSE) hoặc phiên bản mới hơn (GPL-3.0-or-later). Các phiên bản trước 0.2.0 của Winc gốc từng dùng Apache License 2.0; xem [`NOTICE`](./NOTICE).
- Dự án gốc: **Winc** bởi [DEEIX AI](https://github.com/DEEIX-AI/Winc) — trang chủ [winc.si](https://winc.si).
- README tiếng Trung của dự án gốc: [`README.zh-CN.md`](./README.zh-CN.md).
