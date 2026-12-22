# Plan — Notebook `.ipynb` editing parity (LIVE TRACKER)

Cập nhật cuối: 2026-12-22 (sau phiên hoàn tất P0 — xem Progress log cuối).

Tài liệu thiết kế chi tiết + đối chiếu VS Code/Zed:
[docs/notebook-editing-plan.md](docs/notebook-editing-plan.md). Đọc tài liệu đó trước
khi làm tiếp. File này là nơi theo dõi tiến độ để **bất kỳ agent nào** cũng tiếp tục được.

Quy tắc: chỉ tick `[x]` khi code đã xong **và** test/kiểm tra ghi kèm đã qua. Ghi ngắn
vào `Progress log` mỗi khi dừng. Không commit/push trừ khi người dùng yêu cầu.

## TRẠNG THÁI HIỆN TẠI (đọc trước tiên)

### Đã hoàn thành
1. `docs/notebook-editing-plan.md` — kế hoạch đầy đủ: đối chiếu VS Code/Zed/WinC
   editor/notebook hiện tại, kiến trúc đề xuất, lộ trình P0–P3, rủi ro, quyết định chờ.
2. `crates/winc-app/src/app/preview/notebook/edit.rs` — `CellEdit`:
   - Undo/redo bằng delta (`EditOp { from, removed, inserted, before/after caret+anchor, kind }`),
     không copy cả text; `MAX_UNDO=128`, `MAX_UNDO_BYTES=1MB` (`trim_stack`).
   - Gom nhóm gõ phím (`OP_INSERT`), Backspace (`OP_BACKSPACE`), Delete (`OP_DELETE`);
     `move_to` và các lệnh chọn gọi `stop_merge()` để ngắt nhóm.
   - `revision: u64` — tăng mỗi lần text đổi (edit/undo/redo), để `notebook_key` biết có
     cần bump `live_version` mà không so sánh cả chuỗi.
   - `copy_text()` — copy vùng chọn, hoặc cả dòng (kèm `\n`, thêm `\n` nếu là dòng cuối
     không có newline) + cờ `whole_line`.
   - Hàm khác: `prev_word`/`next_word`; `backspace_with(word)`, `delete_with(word)`;
     `home` (smart), `doc_start`, `doc_end`, `page`, `select_line` (Ctrl+L, lặp lại mở rộng xuống);
     `insert_auto` (auto-pairs dùng `winc_config::AutoPairs`, có wrap selection/skip close);
     `paste_text(text, whole_line)` (thụt lề nhiều dòng; whole-line chèn lên trên);
     `delete_line`, `move_lines`, `copy_lines`, `open_line`, `join_lines`;
     `toggle_line_comment(prefix)` (giữ vùng chọn toàn bộ các dòng sau khi toggle),
     `toggle_block_comment(open, close)`; `delete_to_line_start`, `delete_to_line_end`,
     `indent_at_caret`.
   - Giữ API cũ (`new`, `has_selection`, `selection`, `line_col`, `offset`, `line_end`,
     `word_left/right`, `up/down`, `left/right`, `select_word_at`, `select_line_at`,
     `select_all`, `replace`, `backspace`, `delete`, `newline`, `indent_lines`, `undo/redo`).
   - **22 test trong `edit.rs` — pass 22/22** (`cargo test --locked -p winc-app --lib notebook`).
3. `crates/winc-app/src/app/preview/notebook.rs` — đã nối engine vào `notebook_key`:
   - Chữ ký `notebook_key(&mut self, event, stroke: Option<winc_keymap::Stroke>, cmd)`;
     `app/input/keyboard.rs` (~dòng 201) truyền `stroke`.
   - Đang chờ chord: nếu cặp `(first, second)` là `Lookup::Run` có action `Group::Edit` thì
     xoá `pending_chord` và thực thi trong cell; còn lại `return false` cho `on_shortcut`.
   - `Ctrl+S` → `notebook_commit_edit()` rồi `return false`; `Ctrl+Enter` giữ logic chạy cell.
   - Enter/Esc/Tab do cell tự xử lý (không tra keymap) → `Shift+Enter` vẫn chạy + sang cell sau.
   - Các phím khác tra `winc_keymap::lookup(&current(), stroke, None, self.key_context())`:
     `Lookup::Chord` → `false`; `Lookup::Run(actions)` → action đầu tiên `Group::Edit` gọi
     `notebook_edit_action` (action Edit chưa hỗ trợ vẫn bị tiêu thụ); không có action Edit →
     `return false` cho global/find (kể cả `Ctrl+F`, `Ctrl+W`…).
   - `Lookup::None` + `cmd`: fallback Ctrl+Z/Shift+Z/Y, Ctrl+A/C/X/V, Ctrl+Backspace/Delete
     (theo từ), Ctrl+Left/Right, Ctrl+Home/End; tổ hợp lạ bị tiêu thụ.
   - Không `cmd`: Tab (Shift+Tab outdent; có selection block-indent; không selection chèn
     `tab_width` space tại caret), Backspace/Delete theo từ (macOS dùng Alt), smart Home,
     End, PageUp/Down (`self.page_lines()`), Alt+←/→ theo từ (macOS), arrows, gõ chữ qua
     `insert_auto(text, auto_pairs)`.
   - `notebook_insert_text` (IME) → `edit.insert_typed(text)`; gõ chữ để bắt đầu edit cũng
     dùng `insert_auto`.
   - Helper mới: `notebook_after_edit(changed)`, `notebook_edit_action(action)`,
     `notebook_clipboard_action(action)` (copy/cut cả dòng khi không có selection; paste
     whole-line khi `clipboard.holds_line`).
   - Action đã map: Undo, Redo, SelectAll, Copy, Cut, Paste, ToggleComment (code `#`,
     Markdown `<!-- -->`), ToggleBlockComment (Markdown; code no-op), DeleteLine,
     DeleteAllLeft, DeleteAllRight, MoveLinesUp/Down, CopyLinesUp/Down,
     InsertLineBelow/Above, JoinLines, IndentLines, OutdentLines, SelectLine.
4. `plan.md` — file theo dõi này.

### Còn lại / lưu ý cho phiên sau
- P0 coi như xong; bước tiếp theo là Phase 2 (P1: multi-cursor + find/replace) — xem checklist.
- `Tab`/IDE: preset đang dùng trong config máy test là `vscode` (Ctrl+/ comment,
  Alt+↑/↓ move lines, Ctrl+L select line, Ctrl+Shift+K delete line, Ctrl+Y redo).
  Với preset `idea`: Ctrl+Shift+/ = comment, Ctrl+Y = delete line, Ctrl+D = copy line down,
  Alt+J = add next occurrence (P1, hiện bị tiêu thụ no-op).
- `Ctrl+D` trên VS Code = AddNextOccurrence (P1) nên hiện chưa nhân dòng; muốn nhân dòng
  theo VS Code dùng Shift+Alt+↓ hoặc đổi sang P1.
- Các action `Group::Edit` chưa hỗ trợ (AddNextOccurrence, ExpandSelection, TransposeLetters,
  TransformToUppercase/Lowercase, SortLines, TrimTrailingWhitespace, Format, Fold, …) hiện
  bị tiêu thụ (không làm gì) trong cell, không lọt xuống JSON.
- Chord Ctrl+K trong VS Code (vd `Ctrl+K Ctrl+F`) mà ra lệnh Edit chưa hỗ trợ cũng bị tiêu thụ.
- `Ctrl+Z` khi cursor ở cell chỉ undo trong cell (đúng thiết kế P0); undo cấp notebook
  (`notebook_undo`) vẫn dùng khi không ở trong cell (Ctrl+Z lúc command mode).
- GUI đã test tay (theme sáng, preset vscode, file `train_minimal.ipynb`): auto-pairs
  `(` → `()`, `'` lồng trong `()` → `('')`; Ctrl+Z hoàn tác đúng từng bước; Ctrl+/ đổi
  comment Markdown `<!-- -->` và dòng code `#`; Alt+↑/↓ đổi chỗ dòng; Tab chèn 4 space tại
  caret; Ctrl+Backspace xoá từ; Ctrl+L chọn cả dòng (kèm `\n`); Ctrl+C/Ctrl+V nhân dòng;
  Ctrl+X cắt cả dòng; Ctrl+Z khôi phục sau khi cắt. Không lưu file mẫu.

### Thông tin môi trường / lệnh
- Repo: `D:/Linux/WinC/Winc`.
- Env cargo:
  `RUSTUP_HOME='D:\Linux\WinC\rustup' CARGO_HOME='D:\Linux\WinC\cargo' CARGO_TARGET_DIR='D:\Linux\WinC\target' PATH="/d/Linux/WinC/cargo/bin:$PATH"`.
- Chạy test edit nhanh (sau khi compile cache):
  `cargo test --locked -p winc-app --lib notebook::edit 2>&1 | tail -40`
- Toàn bộ test notebook: `cargo test --locked -p winc-app --lib notebook`
- Build: `taskkill //F //IM winc.exe` rồi `bash /d/Linux/WinC/build.sh`;
  output `D:/Linux/WinC/target/debug/winc.exe`.
- GUI helpers: `D:/Linux/WinC/shot.ps1` (chụp `shot.png`), `D:/Linux/WinC/ui.ps1`
  (`-Action click|dclick|drag|scroll|key -X -Y ...`).
  Notebook mẫu: `D:\Aurora\CS\CSI-17\Buoi_9\SPCK-CSI-19\notebooks\train_minimal.ipynb`.
- Long-running commands: dùng timeout đủ lớn hoặc BACKGROUND; phiên trước bị ngắt do
  lệnh test chạy lâu.

### Quyết định tạm thời (chưa người dùng xác nhận, ghi rõ khi báo cáo)
1. Follow preset keymap đang hoạt động (mặc định IDEA: Ctrl+D nhân dòng, Alt+J thêm match,
   Ctrl+R thay thế; preset VS Code: Ctrl+D thêm match, Ctrl+H thay thế).
2. Giữ `Shift+Enter` hiện tại (chạy + sang cell kế tiếp hiện có).
3. Không thêm phím chèn dòng trong cell (Ctrl+Enter/Shift+Enter đang chạy cell).
4. Toggle comment Markdown dùng `<!-- -->`.

## CHECKLIST

### Phase 0 — Nền tảng

- [x] 0.1 `CellEdit`: gom nhóm gõ phím + undo delta/giới hạn bộ nhớ.
      File: `app/preview/notebook/edit.rs`. Xác nhận `cargo test --locked -p winc-app --lib notebook`:
      **22/22 pass** (20 test cũ đã sửa + 2 test mới `copy_text_takes_line_or_selection`,
      `revision_tracks_text_changes_only`).
- [x] 0.2 Module/hàm ánh xạ `Action` → lệnh notebook để tái dùng keymap preset.
      `notebook_key` nhận `stroke` từ `app/input/keyboard.rs` (~dòng 201);
      `winc_keymap::lookup(&current(), stroke, None, self.key_context())`; `Group::Edit` →
      `notebook_edit_action` (hoặc tiêu thụ nếu chưa hỗ trợ); global/find → `return false`;
      `Lookup::Chord` → `return false`; chord đang chờ có đích `Group::Edit` → xử lý trong cell
      và xoá `pending_chord`.

### Phase 1 — P0: một cell ngang editor mặc định

- [x] 1.1 `Ctrl+Backspace`/`Ctrl+Delete` xoá từ: `backspace_with(true)`/`delete_with(true)`.
      Đã nối: fallback `cmd` trong `notebook_key`; raw `Backspace`/`Delete` truyền `word`
      (Alt trên macOS, `cmd` trên Windows). GUI: Ctrl+Backspace xoá "insta    " đúng.
- [x] 1.2 Smart `Home`, `Ctrl+Home/End`, `PageUp/PageDown` (+Shift): `home`,
      `doc_start`, `doc_end`, `page`. Đã nối: `Home` raw gọi `edit.home(shift)`;
      `PageUp/Down` dùng `self.page_lines()`; Ctrl+Home/End ở fallback `cmd`.
- [x] 1.3 `SelectLine` (`Ctrl+L`): `select_line()`; triple-click giữ nguyên.
      Đã map Action `SelectLine`; GUI: Ctrl+L chọn cả dòng kèm `\n`, caret sang dòng dưới.
- [x] 1.4 Thao tác dòng: `delete_line`, `move_lines`, `copy_lines`, `open_line`,
      `join_lines`. Đã map `DeleteLine`, `MoveLinesUp/Down`, `CopyLinesUp/Down`,
      `InsertLineBelow/Above`, `JoinLines`. GUI: Alt+↑/↓ đổi chỗ dòng đúng (preset vscode).
- [x] 1.5 Toggle comment: `toggle_line_comment("#")` cho code,
      `toggle_block_comment("<!--","-->")` cho Markdown. Đã map `ToggleComment`/
      `ToggleBlockComment`; `toggle_line_comment` giữ selection toàn bộ dòng sau khi toggle
      để lần bấm sau bỏ comment đúng. GUI: Ctrl+/ comment/bỏ comment cả code lẫn Markdown.
- [x] 1.6 Auto-pairs: `insert_auto(text, self.config.auto_pairs)` trong nhánh gõ chữ và khi
      gõ chữ bắt đầu edit; IME `notebook_insert_text` dùng `insert_typed`.
      GUI: `(` → `()`, `'` → `('')`.
- [x] 1.7 Paste thông minh + copy/cut cả dòng: `paste_text(text, whole_line)`;
      `notebook_clipboard_action` dùng `self.clipboard.holds_line(&text)`, `copy_text()`
      (không selection → cả dòng + `\n`, `whole_line=true`); cut gọi `delete_line()`.
      GUI: Ctrl+C/Ctrl+V nhân dòng, Ctrl+X cắt cả dòng, Ctrl+Z khôi phục.
- [x] 1.8 `Tab` chèn thụt lề tại con trỏ (`indent_at_caret`) và `Ctrl+]`/`Ctrl+[`
      (`indent_lines`); `Tab` có selection vẫn block-indent, `Shift+Tab` outdent.
      Đã map `IndentLines`/`OutdentLines`; GUI: Tab chèn 4 space tại caret.
- [x] 1.9 Định tuyến keymap theo preset (IDEA + VS Code), không nuốt phím toàn cục
      (`Ctrl+S`, `Ctrl+F`, `Ctrl+W`). Map: `Undo`, `Redo`, `SelectAll`, `Copy`, `Cut`, `Paste`,
      `ToggleComment`, `ToggleBlockComment`, `DeleteLine`, `MoveLinesUp/Down`,
      `CopyLinesUp/Down`, `InsertLineBelow/Above`, `JoinLines`, `IndentLines`, `OutdentLines`,
      `SelectLine`, `DeleteAllLeft`, `DeleteAllRight`. `Ctrl+S` → `notebook_commit_edit()` rồi
      `return false`. Action `Group::Edit` chưa hỗ trợ vẫn tiêu thụ. Chord `Ctrl+K Ctrl+…`
      có action Edit được xử lý/tiêu thụ trong cell.
- [x] 1.10 Kiểm chứng P0:
      - `cargo test --locked -p winc-app --lib notebook` → **22 passed, 0 failed**.
      - `cargo build --locked -p winc` (build.sh) → thành công, không còn cảnh báo dead_code.
      - GUI (preset `vscode`, file `train_minimal.ipynb`): auto-pairs, Ctrl+Z, Ctrl+/ (code +
        Markdown), Alt+↑/↓, Tab, Ctrl+Backspace, Ctrl+L, Ctrl+C/V nhân dòng, Ctrl+X, Ctrl+Z —
        đều đúng. Theme sáng + tối hiển thị đúng. RAM lúc mở file: ~54.6 MB (cả hai theme).
        Không lưu file mẫu; config đã trả lại `"theme": "light"`.

### Phase 2 — P1: multi-cursor + find/replace

- [x] 2.1 `CellEdit` multi-range selection (primary + secondary, sorted/non-overlap, cap ~256),
      áp lệnh từ cuối về đầu; giữ accessor tương thích.
      Đã làm: `Selection` + `extra: Vec<Selection>` (primary vẫn ở `caret`/`anchor`, tương thích
      accessor cũ); `EditOp` đổi sang `deltas: Vec<Delta>` + `before/after: Vec<Selection>`;
      `apply_sites` áp từ cuối về đầu, gộp trùng/overlap (ưu tiên primary), merge undo cho gõ/
      backspace/delete nhiều con trỏ, undo/redo khôi phục mọi vùng chọn; multi-aware: insert/
      replace/auto-pairs fallback/newline/paste/backspace/delete theo từ/delete_to_line_start/end/
      delete_line/cut/toggle_line_comment/toggle_block_comment/indent_lines/indent_at_caret/
      open_line/join_lines + di chuyển (left/right/word/up/down/home/doc/page); `move_lines`/
      `copy_lines`/`select_line`/`select_*`/`move_to` tạm thu về primary (`ensure_single`).
      Thêm API: `add_cursor`, `toggle_cursor_at`, `clear_extra_cursors`, `cursor_undo`,
      `add_cursor_vertical`, `add_cursors_to_line_ends`, `add_next_occurrence(skip)`,
      `select_all_occurrences`, `extra_selections`, `has_multi`, `selections`, `copy_text`/
      `cut` nhiều vùng. **28/28 test pass** (`cargo test --locked -p winc-app --lib notebook`).
- [x] 2.2 Vẽ mọi vùng chọn + con trỏ (`view/preview/notebook.rs`: `draw_edit_selection`,
      `draw_edit_caret`); con trỏ chính nhấp nháy, phụ cố định.
      Đã làm: `draw_edit_selection` vẽ mọi range (primary + `extra_selections`); `draw_edit_caret`
      nhận `blink: bool`, vẽ extra luôn + primary theo `app.blink.visible`, trả `Rect` để
      `app.note_blink_rect`. GUI xác nhận: 3 vùng "import" tô cùng màu, 3 caret hiển thị.
- [x] 2.3 Lệnh multi-cursor theo preset: AddNextOccurrence, SkipToNextOccurrence,
      SelectAllOccurrences, AddCursorAbove/Below, Alt+click, AddCursorsToLineEnds, CursorUndo,
      Esc bỏ con trỏ phụ.
      Đã làm: `notebook_edit_action` map các action trên (thêm `SkipToNextOccurrence`,
      `AddNextOccurrence`, `SelectAllOccurrences|SelectAllMatches`, `AddCursorAbove/Below`,
      `AddCursorsToLineEnds`, `CursorUndo`, `RemoveSecondaryCursors`); `Cut` dùng `edit.cut()`;
      paste whole-line chỉ khi `!has_selection() && !has_multi()`; Esc: multi → bỏ con trỏ phụ,
      có selection → collapse primary, không → thoát edit; Alt+click trong `click_notebook`
      (đang edit đúng cell) → `edit.toggle_cursor_at(at)`. GUI (preset `vscode`,
      `train_minimal.ipynb`, không lưu): Ctrl+D ×3 chọn 3 "import", gõ `X` thay cả 3,
      Ctrl+Z khôi phục cả 3 + 3 vùng chọn đúng; Esc bỏ con trỏ phụ giữ primary;
      Ctrl+Alt+↓ ×2 + gõ `Z` chèn 3 dòng cùng cột; Alt+click (sau click vào cell) thêm con trỏ,
      gõ `Q` chèn đúng 2 vị trí; Ctrl+U bỏ con trỏ vừa thêm; Ctrl+A rồi Shift+Alt+I đặt con trỏ
      cuối mọi dòng, gõ `.` chèn cuối từng dòng, Ctrl+Z một bước khôi phục; Ctrl+Shift+L chọn
      đủ 8 "import". (SkipToNextOccurrence chỉ test unit do chord Ctrl+K Ctrl+D.)
- [ ] 2.4 Tìm notebook `Ctrl+F` (source trước): tuỳ chọn case/word/regex, lịch sử, seed từ
      vùng chọn/từ dưới con trỏ, tô sáng mọi match + match hiện tại, F3/Shift+F3/Enter/Shift+Enter,
      cuộn tới cell, mở sửa nếu match ở source. Dùng `TextSearch` (`winc-editor/src/editing/search.rs`),
      trạng thái mới trong `NotebookPreview` (không dùng `bars.search` bám Document),
      nối vào `open_find`/`FindBar` khi tab đang là notebook. Giới hạn 10k match, giải phóng khi đóng.
- [ ] 2.5 Thay thế theo preset (`Ctrl+H`/`Ctrl+R`): thay một / tất cả qua nhiều cell, một bước undo
      (`rewrite_notebook` đúng một lần), flash số chỗ đã thay.
- [ ] 2.6 Lệnh bổ sung: `delete_to_line_start/end` (engine đã có), toggle block comment,
      change case (`winc_core::transform::Case`), expand/shrink selection, transpose chars.
- [ ] 2.7 Kiểm chứng P1: test, build, GUI (multi-cursor, find/replace, undo), RAM.

### Phase 3 — P2: command mode + parity notebook

- [ ] 3.1 Mô hình chọn cell: `selected: Vec<usize>` + anchor; viền cell/vùng chọn.
- [ ] 3.2 Phím command mode: J/K hoặc ↑/↓ chọn cell, Shift+↑/↓ chọn nhiều, Enter sửa, Esc về
      command, A/B thêm cell, dd xoá (chờ phím như `PendingChord`), M/Y đổi loại,
      L / Shift+L bật tắt số dòng (nhớ đưa cờ vào khóa cache).
- [ ] 3.3 `Alt+↑/↓` di chuyển cell; copy/cut/paste cell (clipboard nội bộ lưu kind/source/metadata).
- [ ] 3.4 Phím chạy: Ctrl+Enter chạy, Shift+Enter (quyết định UI), Alt+Enter chạy + chèn cell dưới
      giữ focus, phím Run All, restart/interrupt.
- [ ] 3.5 Mở rộng find sang Markdown đã render + output text, bộ lọc phần như VS Code.
- [ ] 3.6 Kéo thả di chuyển cell; sort/remove duplicate lines; trim trailing whitespace;
      jump to bracket; column select.
- [ ] 3.7 Kiểm chứng P2.

### Phase 4 — P3: nâng cao (tuỳ chọn)

- [ ] 4.1 Completion/hover/format/diagnostics cho cell.
- [ ] 4.2 Snippets; live Markdown preview + confirm; outline; variable explorer; diff; run by line.
- [ ] 4.3 Hồi quy toàn bộ + báo cáo RAM.

## Hướng dẫn chi tiết cho agent tiếp theo (bắt đầu Phase 2 — P1)

P0 đã xong và đã nối vào `notebook_key`. Bắt đầu từ `edit.rs` rồi mới sang view/input.

1. **2.1 Multi-range trong `CellEdit`** (`app/preview/notebook/edit.rs`):
   - Thêm danh sách vùng chọn phụ (`Vec<(usize, usize)>` hoặc struct `Range { anchor, caret }`)
     cộng với primary hiện có (`anchor`/`caret`); luôn chuẩn hoá sorted + không chồng lấn,
     gộp vùng trùng/chạm nhau, cap ~256 (bỏ bớt vùng xa primary khi vượt).
   - Giữ nguyên accessor cũ (`anchor`/`caret`/`selection()` trả primary) để code hiện tại
     không phải sửa. Thêm `ranges()`/`set_ranges(...)`/`has_multi()`/`add_cursor(offset)`.
   - Các lệnh sửa nhiều vùng: `insert_typed`/`insert_auto` chèn cùng text ở mọi vùng,
     `backspace_with`/`delete_with` xoá theo từng vùng, `delete_line`/`move_lines`/`copy_lines`/
     `indent_lines`/`toggle_line_comment` xử lý hợp nhất theo dòng của mọi vùng rồi áp từ
     cuối về đầu. Undo vẫn ghi delta từng edit, `stop_merge()` hợp lý; mỗi vùng có caret
     riêng sau lệnh.
   - Undo/redo phải khôi phục được trạng thái nhiều vùng (thêm snapshot ranges vào `EditOp`
     hoặc `ranges_before/after`).
   - Test: thêm test cho multi-range (add next occurrence 2–3 chỗ, gõ thay mọi vùng, xoá,
     undo/redo, comment nhiều dòng rời rạc, cap 256).
2. **2.2 Vẽ** `view/preview/notebook.rs`: hiện `draw_edit_selection`/`draw_edit_caret` chỉ vẽ
   primary; sửa để vẽ mọi vùng chọn (cùng màu) và mọi caret (primary nhấp nháy, phụ cố định).
3. **2.3 Lệnh multi-cursor** theo preset (`winc-keymap`):
   - `AddNextOccurrence` (VS Code `Ctrl+D`, IDEA `Alt+J`): nếu chưa có selection, chọn từ dưới
     caret; nếu có, thêm occurrence kế tiếp của text đang chọn (wrap/wrap-around) và giữ primary;
     `SkipToNextOccurrence` bỏ qua match kế tiếp; `SelectAllOccurrences` (VS Code
     `Ctrl+Shift+L`, IDEA `Ctrl+Alt+Shift+J`) thêm tất cả; `AddCursorAbove/Below`
     (`Ctrl+Alt+↑/↓` VS Code, `Ctrl+Alt+Shift+↑/↓` IDEA — kiểm tra `presets.rs` thật);
     `AddCursorsToLineEnds` (VS Code `Shift+Alt+I`); `CursorUndo` (VS Code `Ctrl+U`); `Esc` bỏ
     con trỏ phụ trước khi thoát edit; Alt+click (`app/input/mouse/click.rs`) thêm/bỏ caret.
   - Map các action này trong `notebook_edit_action`; action Edit chưa hỗ trợ vẫn tiêu thụ.
4. **2.4–2.5 Find/replace**: xem `docs/notebook-editing-plan.md` phần find/replace; dùng
   `TextSearch` (`winc-editor/src/editing/search.rs`), trạng thái riêng trong `NotebookPreview`,
   nối `open_find`/`FindBar` khi tab notebook, `Ctrl+H`/`Ctrl+R` thay thế nhiều cell một undo.
5. **2.6–2.7**: change case (`winc_core::transform::Case`), expand/shrink selection, transpose,
   rồi test + build + GUI + RAM.

Sau mỗi bước: `cargo test --locked -p winc-app --lib notebook`, build, test GUI; tick checklist
và ghi Progress log ngay (phiên có thể bị ngắt bất kì lúc nào).

## Progress log

- 2026-12-22 ~04:45: Tạo `docs/notebook-editing-plan.md` + `plan.md`; chưa sửa code.
- 2026-12-22 ~04:58: Viết lại `edit.rs` (undo delta + gom nhóm + toàn bộ lệnh engine P0 + 20 test).
  Lần test đầu: 17/20 pass; 3 test fail đã sửa (`toggle_line_comment` bỏ push nhầm trong vòng
  lặp kiểm tra, sửa kỳ vọng test `old_undo_and_redo_still_work`, thêm `move_to(1,false)` cho
  test `auto_pairs`). Lần chạy xác nhận bị người dùng ngắt — **chưa có kết quả cuối**.
- 2026-12-22 ~05:00: Dừng theo yêu cầu người dùng. Chưa nối engine mới vào `notebook_key`.
  Việc kế tiếp: (1) chạy `cargo test --locked -p winc-app --lib notebook::edit`; (2) làm mục 0.2
  + 1.9 (truyền stroke, ánh xạ Action); (3) nối raw keys/clipboard/paste/Tab; (4) build + GUI.
- 2026-12-22 (phiên P0 hoàn tất): `cargo test --locked -p winc-app --lib notebook` → **22/22 pass**
  (thêm test `copy_text_takes_line_or_selection`, `revision_tracks_text_changes_only`);
  `cargo build --locked -p winc` thành công, hết cảnh báo dead_code; đã nối toàn bộ P0 vào
  `notebook_key` + `notebook_edit_action`/`notebook_clipboard_action`/`notebook_after_edit`
  + `notebook_insert_text`; `app/input/keyboard.rs` truyền `stroke`. `cargo fmt --all` đã chạy.
  GUI test tay (preset `vscode`, `train_minimal.ipynb`, không lưu): auto-pairs `(`→`()`,
  `'`→`('')`; Ctrl+Z từng bước; Ctrl+/ code `#` + Markdown `<!-- -->`; Alt+↑/↓ move line;
  Tab 4 space tại caret; Ctrl+Backspace xoá từ; Ctrl+L chọn cả dòng; Ctrl+C/V nhân dòng;
  Ctrl+X cắt dòng; Ctrl+Z khôi phục. Theme sáng + tối hiển thị đúng; RAM ~54.6 MB cả hai.
  Config trả lại `"theme": "light"`; đã tắt winc.exe. Đã tick 0.1, 0.2, 1.1–1.10.
  Bước tiếp: Phase 2 (P1) bắt đầu từ 2.1 multi-range trong `CellEdit`.
- 2026-12-22 (P1 — 2.1): Viết lại vùng chọn trong `edit.rs` thành đa vùng (`Selection`, `extra`,
  `EditOp { deltas, before, after }`), thêm `apply_sites` + toàn bộ lệnh multi-cursor engine +
  6 test mới; sửa lỗi merge undo offset (dùng shift theo delta trước), `add_next_occurrence`
  lần đầu chỉ chọn từ, `add_cursor_vertical` mở rộng từ mép ngoài. **28/28 test pass**.
  Tiếp theo: 2.2 vẽ mọi vùng chọn/con trỏ; 2.3 nối lệnh multi-cursor + Alt+click + Esc.
- 2026-12-22 (P1 — 2.2 + 2.3): Vẽ multi selection/caret + blink; map action multi-cursor;
  Esc bỏ con trỏ phụ; Alt+click toggle cursor. **28/28 test pass**, `cargo build --locked -p winc`
  sạch cảnh báo, `cargo fmt --all`. GUI test tay đủ mục (xem chi tiết ở checklist 2.2/2.3);
  RAM lúc test ~55.3 MB; đã tắt winc.exe, không lưu file mẫu. Lưu ý khi test GUI: cửa sổ
  terminal OpenCode có thể che/nhận phím thay Winc — dùng `D:\Linux\WinC\focus.ps1` để đưa
  Winc lên trước trước mỗi lần gửi phím; `ui.ps1` có thêm action `altclick`.
  Bước tiếp: 2.4–2.5 find/replace notebook.
