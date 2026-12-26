# Plan — Notebook `.ipynb` editing parity (LIVE TRACKER)

Cập nhật cuối: 2026-12-24 — **chốt phạm vi**: P1 + P2 (Phase 3) đã xong. **Dừng phát triển tính năng**
(không làm P3: completion/hover/format/diagnostics, snippets, live Markdown preview, outline,
variable explorer, diff, run by line). Từ giờ chỉ **sửa lỗi, tối ưu hiệu năng và trải nghiệm
người dùng** — xem Phase 4 (Ổn định) và "Hướng dẫn cho phiên sau".

Tài liệu thiết kế chi tiết + đối chiếu VS Code/Zed:
[docs/notebook-editing-plan.md](docs/notebook-editing-plan.md). Đọc tài liệu đó trước
khi làm tiếp. **Nhật ký lỗi đã sửa (triệu chứng → nguyên nhân → cách sửa, đọc trước khi sửa
để không tái phạm): [docs/notebook-bugfix-log.md](docs/notebook-bugfix-log.md).** File này là nơi theo dõi tiến độ để **bất kỳ agent nào** cũng tiếp tục được.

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
- **Phạm vi đã chốt (2026-12-24): KHÔNG phát triển tính năng nữa.** Không làm P3 (completion,
  hover, format, diagnostics, snippets, live Markdown preview + confirm, outline, variable
  explorer, diff, run by line, …). Mọi việc tiếp theo thuộc Phase 4 — Ổn định: sửa lỗi, tối ưu
  hiệu năng, trau chuốt trải nghiệm người dùng (cảm giác dùng) trên các tính năng cơ bản đã có.
  Không thêm action/lệnh/API mới trừ khi bắt buộc để sửa một lỗi cụ thể.
- Working tree chưa commit/push.
- Sau Phase 3 (P2) chưa build lại release và chưa đo FPS lại — nằm trong Phase 4.2.
- P1 verified: 33/33 test notebook pass, build sạch, GUI multi-cursor/find-replace/undo/change case/expand-shrink/block comment Markdown; RAM ~55–59 MB.
- `TransposeLetters` trong preset `vscode` chỉ bind trên macOS (`ctrl+t`), không bind trên Windows/Linux; đã test unit (kể cả line end/line start/multibyte/undo), GUI không có phím mặc định.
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
5. **(2026-12-24, người dùng chốt)** Dừng phát triển tính năng; chỉ sửa lỗi, tối ưu hiệu năng và
   trải nghiệm người dùng. Không triển khai Phase 4 cũ (P3). Không thêm tính năng mới.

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
- [x] 2.4 Tìm notebook `Ctrl+F` (source trước): tuỳ chọn case/word/regex, lịch sử, seed từ
      vùng chọn/từ dưới con trỏ, tô sáng mọi match + match hiện tại, F3/Shift+F3/Enter/Shift+Enter,
      cuộn tới cell, mở sửa nếu match ở source. Dùng `TextSearch` (`winc-editor/src/editing/search.rs`),
      trạng thái mới trong `NotebookPreview` (không dùng `bars.search` bám Document),
      nối vào `open_find`/`FindBar` khi tab đang là notebook. Giới hạn 10k match, giải phóng khi đóng.
      Đã làm: hoàn thiện `app/preview/notebook/find.rs` (file có sẵn nhưng chưa nối): `NotebookFind`
      (`key {doc, revision, notebook Arc ptr, edit (cell, revision), query, case, word, regex}`,
      `matches` tối đa `MAX_MATCHES`, `error`, `capped`, `current`, `matches_in_cell`, `next_from`,
      `set_current`, `clear`); quét source các cell, dùng `edit.text` cho cell đang sửa; `TextSearch`
      quét đồng bộ khi điều kiện đổi (không cần frame phụ). Nối `open_find`/`search_seed`/
      `find_total_matches`/`search_changed`/`find_next`/`replace_current`/`replace_all`/`close_search`/
      `toggle_line_filter`, `view/find_bar.rs` (`notebook_match_count`, filter nhãn), `app.rs::search_frame`,
      `window.rs` dirty check. Điều hướng: `notebook_find_step(backwards, inclusive)` + `reveal_notebook_match`
      (cuộn tới cell, mở `CellEdit` + `select_range`, `set_current` sau re-scan); `notebook_key` Esc khi
      đang sửa và find mở → `close_search()`. Tô sáng: `draw_find_highlights` trong
      `view/preview/notebook.rs` vẽ nền `p.search_match`/`p.search_current` dưới selection/chữ cho cell
      code/raw và cell đang sửa; cell Markdown đang render chỉ tô khi vào sửa. Giới hạn 10k, đóng find
      thì `find.clear()`.
- [x] 2.5 Thay thế theo preset (`Ctrl+H`/`Ctrl+R`): thay một / tất cả qua nhiều cell, một bước undo
      (`rewrite_notebook` đúng một lần), flash số chỗ đã thay.
      Đã làm: `TextSearch::replace_text` (winc-editor) mở rộng regex group/escape (`${1}`/`\1`,
      newline về `\n`); `notebook_replace_current` thay trong `CellEdit` khi selection trùng match
      (không phải thì nhảy tới match kế), thay xong re-scan + nhảy match kế; `notebook_replace_all`
      gộp `edit.text` chưa commit vào bản clone, thay mọi cell từ cuối về đầu bằng `find_all` +
      `replace_text`, `rewrite_notebook` một lần (một bước Undo), bỏ editor khỏi trạng thái edit,
      flash `editor-replaced`/`editor-replace-none`, clear + re-scan find. Test mới trong
      `app/snapshot/notebook.rs`: `notebook_find_searches_cells_and_replaces_in_one_undo`,
      `notebook_find_regex_replacement_expands_groups`. **30/30 test notebook pass**
      (`cargo test --locked -p winc-app --lib notebook`), `cargo build --locked -p winc` sạch cảnh báo,
      `cargo fmt --all`. GUI (preset `vscode`, `train_minimal.ipynb`, không lưu): `Ctrl+F` gõ `import`
      → 1/12, Enter → 2/12 cuộn tới code cell + mở sửa, mọi "import" tô nền, match hiện tại đậm hơn;
      `Ctrl+H` gõ `xyz`, Enter thay 1 chỗ → 2/11, `Ctrl+Alt+Enter` → flash "Replaced 11 occurrences"
      (Markdown cập nhật lại), Esc đóng find rồi `Ctrl+Z` một bước khôi phục toàn bộ 12 "import" và
      xoá `xyz`; RAM lúc test ~59.0 MB; đã tắt winc.exe, không lưu file mẫu.
- [x] 2.6 Lệnh bổ sung: `delete_to_line_start/end` (engine đã có), toggle block comment,
      change case (`winc_core::transform::Case`), expand/shrink selection, transpose chars.
      Đã làm: `edit.rs` thêm `word_span`, `change_case(Case)` (multi-aware qua `apply_sites`,
      empty selection đổi từ tại caret giữ caret tương đối, selection giữ hướng, không đổi thì
      không ghi undo); `expand_stack` + `expand_one`/`expand_selection`/`shrink_selection`
      (candidate hẹp nhất rộng hơn: word → string → bracket trong/ngoài → line có/không thụt lề
      → kèm newline → cả cell; multi-aware; shrink không có lịch sử thì collapse về `start`;
      xoá `expand_stack` khi edit/undo/redo); `transpose_chars` (char-level, chỉ single empty
      selection; giữa dòng đổi ký tự trước/sau caret, cuối dòng đổi 2 ký tự trước; `head==tail`
      chỉ dời caret; undo được). `notebook_edit_action` map `TransformToUppercase/Lowercase/
      Titlecase/ToggleCase`, `ExpandSelection`, `ShrinkSelection`, `TransposeLetters`;
      `DeleteAllLeft/Right`, `ToggleBlockComment` Markdown (code no-op) đã map sẵn.
      Test mới `change_case_selection_caret_and_multi`, `expand_and_shrink_selection`,
      `transpose_chars_positions_and_undo`. **33/33 test notebook pass** (`cargo test --locked
      -p winc-app --lib notebook`), `cargo build --locked -p winc` sạch cảnh báo, `cargo fmt --all`.
      GUI (preset `vscode`, `train_minimal.ipynb`, không lưu): trong Markdown edit, Ctrl+Shift+U
      đổi "loại" → "LOẠI", Ctrl+Z khôi phục; Shift+Alt+→ ×2 mở rộng vùng chọn, Shift+Alt+← ×2
      thu lại đúng từ "loại"; Shift+Alt+A bọc `<!-- loại -->` (lần bấm nữa khi dòng chưa bắt đầu
      bằng marker bọc thêm lớp ngoài — đúng hành vi toggle block theo dòng; toggle gỡ đã có
      test engine `comments_toggle`). Ctrl+T không bind trên Windows ở preset `vscode` (chỉ macOS),
      nên transpose kiểm bằng unit test. RAM lúc test ~55.1 MB; đã tắt winc.exe, không lưu file mẫu.
- [x] 2.7 Kiểm chứng P1: test, build, GUI (multi-cursor, find/replace, undo), RAM.
      `cargo test --locked -p winc-app --lib notebook` → **33 passed, 0 failed**;
      `cargo build --locked -p winc` → `Finished dev profile`, không cảnh báo.
      GUI (preset `vscode`, `train_minimal.ipynb`, không lưu) qua các phiên: multi-cursor
      (Ctrl+D ×3 thay 3 chỗ, Ctrl+Z khôi phục cả 3, Ctrl+Alt+↓ chèn nhiều dòng, Alt+click,
      Ctrl+U, Shift+Alt+I, Ctrl+Shift+L, Esc bỏ con trỏ phụ); find/replace (Ctrl+F `import`
      1/12 → Enter cuộn + sửa cell, highlight mọi match, Ctrl+H thay 1, Ctrl+Alt+Enter thay 11,
      Ctrl+Z một bước khôi phục); 2.6 (change case, expand/shrink, block comment Markdown);
      RAM ~55.1–59.0 MB; đã tắt `winc.exe` sau mỗi lần test, không lưu file mẫu.

### Phase 3 — P2: command mode + parity notebook

- [x] 3.1 Mô hình chọn cell: `selected: Vec<usize>` + anchor; viền cell/vùng chọn.
- [x] 3.2 Phím command mode: J/K hoặc ↑/↓ chọn cell, Shift+↑/↓ chọn nhiều, Enter sửa, Esc về
      command, A/B thêm cell, dd xoá (chờ phím như `PendingChord`), M/Y đổi loại,
      L / Shift+L bật tắt số dòng (nhớ đưa cờ vào khóa cache).
- [x] 3.3 `Alt+↑/↓` di chuyển cell; copy/cut/paste cell (clipboard nội bộ lưu kind/source/metadata).
- [x] 3.4 Phím chạy: Ctrl+Enter chạy, Shift+Enter (quyết định UI), Alt+Enter chạy + chèn cell dưới
      giữ focus, phím Run All, restart/interrupt.
- [x] 3.5 Mở rộng find sang Markdown đã render + output text, bộ lọc phần như VS Code.
- [x] 3.6 ~~Kéo thả di chuyển cell~~ (đã bỏ 2026-12-24 theo yêu cầu người dùng — gỡ grip 6 chấm,
      `Drag::NotebookMove`, test kéo thả; dùng Alt+↑/↓ hoặc copy/cut/paste cell để đổi thứ tự);
      sort/remove duplicate lines; trim trailing whitespace;
      jump to bracket; column select.
- [x] 3.7 Kiểm chứng P2.

### Phase 4 — Ổn định: sửa lỗi + hiệu năng + trải nghiệm người dùng (KHÔNG thêm tính năng)

Quy tắc: không thêm tính năng/action/lệnh/API mới. Mỗi thay đổi phải nhắm vào một lỗi, một
điểm nghẽn hiệu năng hoặc một điểm khó chịu khi dùng (cảm giác gõ/cuộn/phản hồi/bố cục).
Mục cũ (P3: completion/hover/format/diagnostics, snippets, live preview, outline, variable
explorer, diff, run by line) **đã bỏ** — không làm.

- [ ] 4.1 **Rà soát và sửa lỗi** các luồng cơ bản đã có: gõ tiếng Việt/IME, tổ hợp phím theo
      preset (`vscode`/`idea`), clipboard/copy-cut-paste, undo/redo, multi-cursor,
      find/replace + bộ lọc phần, command mode (chọn/di chuyển/chèn/xoá/đổi loại cell,
      kéo thả), Ctrl+Enter/Shift+Enter, lưu & mở file, file CRLF, notebook lớn, JSON lỗi/ít
      gặp. Ghi lại lỗi tìm được + test hồi quy cho từng lỗi sửa.
- [ ] 4.2 **Hiệu năng**: build release, đo bằng `WINC_FRAME_LOG=1` trên notebook thật (cuộn, gõ,
      mở find, animation sidebar/terminal, full-width); giữ `draw_p95` dưới 16.67 ms/frame,
      `slow_frames` thấp, RAM ổn định; theo đúng "Ghi chú chống hồi quy" bên dưới (không rebuild
      cache toàn bộ mỗi frame, không decode lại ảnh, giữ `outputs` cache).
- [ ] 4.3 **Trải nghiệm người dùng (cảm giác dùng)**: độ trễ gõ/caret, cuộn mượt, highlight/
      selection/caret rõ ở theme sáng + tối, phản hồi trạng thái (đã lưu, cell đang chạy, thông
      báo), bố cục không giật/nhảy khi mở-đóng find bar/sidebar, touch/scroll wheel mượt.
      Không đổi hành vi/phím đã chốt nếu không có lý do rõ ràng.
- [ ] 4.4 **Hồi quy + báo cáo**: `cargo test --locked -p winc-app --lib notebook` (hiện 42/42)
      và toàn bộ `cargo test --locked -p winc-app --lib` (hiện 448 pass, 0 fail, 6 ignored);
      build debug + release sạch cảnh báo; `cargo fmt --all`; GUI smoke các luồng ở 4.1; báo cáo
      RAM + FPS trước/sau thay đổi.

## Hướng dẫn cho phiên sau (Phase 4 — ổn định, KHÔNG thêm tính năng)

1. **Không phát triển tính năng.** Mọi yêu cầu "thêm X" mới trả lời là ngoài phạm vi (đã chốt
   2026-12-24); chỉ sửa lỗi / tối ưu hiệu năng / cải thiện cảm giác dùng.
2. Việc đầu tiên: build release và đo lại FPS + RAM sau Phase 3 (chưa làm):
   `taskkill //F //IM winc.exe` → build `bash /d/Linux/WinC/build.sh` (debug) hoặc
   `cargo build --release --locked -p winc`, chạy với `WINC_FRAME_LOG=1` trên
   `D:\Aurora\CS\CSI-17\Buoi_9\SPCK-CSI-19\notebooks\train_minimal.ipynb` và notebook thật
   (ASL_Model nếu có), thử: cuộn, gõ liên tục, Ctrl+F, Ctrl+B, full-width, kéo thả cell.
3. Khi dùng GUI: dùng `D:\Linux\WinC\focus.ps1` và `shot.ps1`/`ui.ps1` như ghi chú môi trường;
   không lưu file mẫu, trả config về như cũ, tắt `winc.exe` sau khi test.
4. Mỗi lần sửa: thêm test nếu là lỗi logic, chạy test notebook + toàn bộ `--lib`, build sạch
   cảnh báo, tick checklist tương ứng và ghi Progress log ngay.
5. Khi đo hiệu năng, so bản debug với bản trước và dùng **release** để kết luận (debug chậm
   hơn do winc-app opt-level 0). Ghi lại số liệu trước/sau vào Progress log.

Ghi chú lịch sử (Phase 3 — P2 đã hoàn tất; xem checklist 3.1–3.7 và Progress log cuối):
P0 + P1 trước đó đã xong; P2 bổ sung command mode (chọn cell, J/K/↑/↓, Shift, Enter/Esc,
A/B/dd/M/Y/L), Alt+↑/↓ di chuyển, copy/cut/paste cell, phím chạy, find mở rộng sang Markdown
render + output text, kéo thả cell, sort/trim/jump bracket/column select. Phần P3 cũ đã bị
hủy theo quyết định 2026-12-24, thay bằng Phase 4 — ổn định.

Ghi chú lịch sử P1 (đã hoàn tất, giữ để tham khảo):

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

## Ghi chú chống hồi quy — animation và cache notebook (đọc trước khi sửa `view/preview/notebook.rs`)

### Triệu chứng người dùng gặp
- Chỉ khi xem `.ipynb`, animation của Winc (rõ nhất là đóng/mở sidebar `Ctrl+B` hoặc
  đóng/mở terminal panel bên phải) có cảm giác low FPS / khựng, dù văn bản thường mượt.
- Thanh cuộn hay gõ trong notebook cũng có thể khựng nếu mỗi frame phải dựng lại toàn bộ cache.

### Nguyên nhân gốc (đã gặp 2 lần)
1. **Lần 1 — `content_left` nằm trong điều kiện invalidate cache.** Khi sidebar mở/đóng,
   `content.w` đổi mỗi frame nên `content_left` đổi mỗi frame; cache bị coi là cũ, xoá
   `cache` + `images`, rồi `build_cache` lại toàn bộ notebook ở mỗi frame của animation.
   Đã sửa: bỏ `content_left` khỏi khóa cấu trúc, chỉ cập nhật `cache.content_left` tại chỗ;
   thêm `previous: Option<NotebookCache>` để chỉ re-layout cell đang sửa / đang chạy khi
   `edit_cell` hoặc `live_version` đổi. Đo release trên ASL_Model: `Ctrl+B` 24 lần trước
   sửa p50 ~8.7ms, p95 ~17ms, ~10/131 slow frame; sau sửa p50 ~6.3ms, p95 ~11–13ms,
   0–5/132–200 slow frame (plain text cùng test p50 ~6.6ms, p95 ~8.0ms, slow 0).
2. **Lần 2 — tùy chọn `notebook.fullWidth` làm `card_width` phụ thuộc animation.** Khi bật
   full-width, `card_width = available = content.w - 2*page_pad - gutter`. Mỗi frame của
   animation (sidebar hoặc terminal panel đổi `content.w`) `card_width` đổi → điều kiện
   `(cache.width - card_width).abs() > 0.01` đúng → `structural_stale = true` → xoá cache,
   xoá/giải mã lại ảnh, `build_cache` lại **tất cả cell** ở từng frame → animation rớt frame.
   Kể cả khi tắt full-width, cửa sổ hẹp (`available < MAX_WIDTH`) cũng bị cùng lỗi.
   **Không được "sửa" bằng cách hoãn reflow đến hết animation:** đã thử và người dùng thấy
   terminal bên phải đè lên nội dung notebook trong lúc animation, hết animation mới cập nhật.
   Cách đúng: vẫn reflow **mỗi frame** theo chiều rộng hiện tại (nội dung không bị đè, không
   nhảy sau animation), nhưng làm cho việc reflow đủ rẻ: cache kết quả `render_output` (HTML →
   Markdown là phần đắt nhất: đo debug ~26ms/8 cell ASL_Model, reflow+draw 37.9ms → còn 18.0ms
   khi bỏ render lại, tức chỉ thêm ~2ms debug so với draw cache) và cache `Arc<Picture>` đã
   giải mã; giữ ảnh pixel cache khi chỉ đổi width/base/style.

### Quy tắc bắt buộc để không tái phạm
1. `NotebookCache` chỉ được rebuild toàn bộ khi **thật sự** đổi: `doc`, `Arc<Notebook>`,
   `base` (font), `style`, `ui` (output collapse/expand), hoặc chiều rộng **sau khi animation
   đã dừng**. Không đưa các giá trị đổi mỗi frame của animation vào khóa cache.
2. Khi chỉ sửa/xoá/undo/redo hoặc kernel đẩy output (`edit_cell`/`live_version`/running cell),
   truyền `previous = Some(cache)` và chỉ re-layout cell bị ảnh hưởng; giữ `images` và các
   `LaidCell` không đổi. Không gọi `images.clear()` nếu không phải rebuild cấu trúc.
3. Khi animation làm đổi bề rộng vùng hiển thị (sidebar, terminal panel), **phải reflow
   ngay trong frame đó** theo `card_width` hiện tại để nội dung luôn khớp vùng hiển thị
   (không có chuyện terminal đè lên card, không chờ hết animation). Muốn vậy mỗi frame phải
   rẻ: `view/preview/notebook.rs` dùng lại `NotebookPreview.outputs` (mảng
   `CachedOutput { output, rendered, picture }` theo từng cell) — so sánh `entry.output == *output`
   để biết output không đổi thì clone `Rendered` đã có, không gọi `render_output` lại; ảnh thì
   dùng lại `Arc<Picture>`. Khi sửa code phải giữ các cache này qua lần đổi width/base/style
   (`build_cache` nhận `&mut output_cache` và không được xoá nó khi chỉ đổi width).
4. Nếu thêm state mới ảnh hưởng layout (số dòng, font, padding, full-width, cỡ chữ ô, ...):
   thêm vào khóa cache ở `view/preview/notebook.rs`. Thêm feature đổi width phải chạy lại test
   animation bên dưới và kiểm tra chi phí reflow mỗi frame.
5. Không decode lại ảnh / SVG / HTML output nặng mỗi frame. `app.preview.notebook.images`
   giữ bitmap đã raster theo kích thước; chỉ clear khi đổi tài liệu/`Arc<Notebook>` hoặc
   `output_version` (kernel/output thay đổi), **không** clear khi chỉ đổi width/font/style
   hoặc source edit. `live_version` còn dùng cho source edit nên không được dùng trực tiếp
   để invalidate ảnh/`output_scroll`.
6. Trong `draw_cache`, chiều rộng và vị trí vẽ lấy từ `cache.width`, `cache.gutter`,
   `cache.content_left` của lần dựng mới (không giữ cache cũ qua animation).

### Test canh gác
- `notebook_full_width_reflows_live_during_width_animation` trong
  `crates/winc-app/src/app/snapshot/notebook.rs`: bật `notebook.full_width = Some(true)`,
  chạy animation ẩn sidebar với `Clock::stopped(...)` ở giữa thời gian, kiểm tra
  `cache.width` **đổi ngay giữa animation** (không chờ hết), card vẫn căn giữa hai bên đều;
  hết animation thì tới chiều rộng cuối; lặp chiều mở sidebar. Test fail nếu ai đó hoãn
  reflow tới hết animation hoặc đưa `content_left` trở lại khóa cache.
- `notebook_output_render_cache_reused_across_width_changes`: đổi width không làm mất
  `outputs` đã render (HTML output vẫn còn cùng nội dung, không render lại).
- Chạy: `cargo test --locked -p winc-app --lib notebook` (hiện **35/35 pass**).
- Kiểm tra thủ công khi cần: build release, chạy `WINC_FRAME_LOG=1`, mở `ASL_Model.ipynb`
  với `notebook.fullWidth = true`, bấm `Ctrl+B` ~24 lần và xem
  `draw_p50_ms` / `draw_p95_ms` / `slow_frames` (xem Progress log cuối). Bản debug luôn
  chậm hơn vì `winc-app` compile opt-level 0 — đừng kết luận từ debug.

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
- 2026-12-23 (P1 — 2.4 + 2.5): Hoàn thiện `app/preview/notebook/find.rs` có sẵn trong repo (trước
  chưa khai báo module, chưa nối): `NotebookFind` + key theo doc revision/Arc ptr/edit revision;
  quét source các cell bằng `TextSearch`, cap `MAX_MATCHES`; nối vào `open_find`/`FindBar`/
  `search_changed`/`find_next`/`replace_*`/`close_search`/`search_frame`/`window.rs`; thêm
  `CellEdit::select_range` và mở `selected_text`; thêm `TextSearch::replace_text` (regex group);
  tô sáng mọi match + current trong `view/preview/notebook.rs`; Esc khi đang sửa đóng find trước.
  Test app mới trong `app/snapshot/notebook.rs` (find/nav/options/replace one + replace all regex +
  one-step undo). **30/30 test notebook pass**, build sạch, fmt. GUI test tay (preset vscode,
  `train_minimal.ipynb`, không lưu): Ctrl+F `import` 1/12 → Enter 2/12 cuộn + sửa cell, highlight
  đủ mọi chỗ; Ctrl+H `xyz` + Enter thay 1 (2/11), Ctrl+Alt+Enter thay 11 (flash "Replaced 11
  occurrences"), Esc + Ctrl+Z một bước khôi phục toàn bộ; RAM ~59.0 MB; đã tắt winc.exe. Đã tick
  2.4, 2.5. Bước tiếp: 2.6 (delete_to_line_start/end, toggle block comment, change case,
  expand/shrink selection, transpose chars), rồi 2.7 kiểm chứng P1.
- 2026-12-23 (P1 — 2.6 + 2.7, hoàn tất P1): `edit.rs` thêm `change_case`, `expand_selection`/
  `shrink_selection` (candidate word/string/bracket/line/cell, stack để shrink), `transpose_chars`;
  `notebook_edit_action` map TransformToUppercase/Lowercase/Titlecase/ToggleCase,
  ExpandSelection, ShrinkSelection, TransposeLetters. 3 test mới; sửa 2 kỳ vọng test ban đầu
  (shrink cần 4 lần để về "bar"; transpose multibyte dùng "aéb"). **33/33 test notebook pass**,
  `cargo build --locked -p winc` sạch cảnh báo, `cargo fmt --all`. GUI test tay (preset vscode,
  `train_minimal.ipynb`, không lưu): Ctrl+Shift+U "loại"→"LOẠI", Ctrl+Z khôi phục;
  Shift+Alt+→ ×2 / ← ×2 mở rộng–thu đúng; Shift+Alt+A bọc `<!-- loại -->`; RAM ~55.1 MB;
  đã tắt winc.exe. Đã tick 2.6, 2.7. Bước tiếp: Phase 3 (P2 command mode 3.1–3.7).
- 2026-12-23 (rà soát UI + FPS sau P1): Chụp lại find/replace bar, highlight match, multi-cursor,
  change case, expand/shrink, block comment Markdown trên `train_minimal.ipynb`. Sửa lỗi bố cục:
  thanh tìm kiếm notebook đè lên thanh công cụ phải (nút Run All bị che, ló mũi tên `>`);
  `view/preview.rs` mở `pub(crate) mod notebook`, `RAIL_W` thành `pub(crate)`, `relayout` lùi
  `layout.search` sang trái `RAIL_W` khi `notebook_find_subject()` (chừa thêm 8px, thu width nếu hẹp).
  UI còn lại không thấy lệch; nút lọc/dock vẫn hiện mờ như các preview khác.
  Đo FPS bằng `WINC_FRAME_LOG=1` (1920x1042, 60Hz): bản debug `target/debug/winc.exe` khi cuộn +
  mở find có `draw_p50` 13–25ms, nhiều `slow_frames` (có đợt 13/18 frame > 16.67ms) → khựng.
  Đã build release (`cargo build --release --locked -p winc`, 10m16s, `target/release/winc.exe`
  26.6 MB), đo lại: `draw_p50` 9.0–9.7ms, `draw_p95` 10.7–12.5ms, 1 slow frame/103 frame,
  RAM ~49.7 MB. Nguyên nhân chậm là bản debug (crate winc-app opt-level 0); bản release đạt
  trong ngân sách 16.67ms/frame. Test notebook 33/33 pass, build debug sạch cảnh báo, fmt.
  Đã tắt winc.exe, không lưu file mẫu.
- 2026-12-23 (FPS notebook + cache): sửa `content_left` khỏi khóa invalidate cache và cập nhật
  tại chỗ; thêm `running_cell` + `previous: Option<NotebookCache>` để chỉ re-layout cell đang
  sửa/đang chạy khi `edit_cell`/`live_version` đổi. Test notebook 33/33 pass; đo release
  (`WINC_FRAME_LOG=1`, ASL_Model, 24× Ctrl+B): sidebar toggle p50 ~6.3–7.3ms, p95 ~11–13ms,
  slow 0–5/132–200 (trước sửa p50 ~8.7ms, p95 ~17ms, ~10/131); plain text p50 ~6.6ms,
  p95 ~8.0ms, slow 0. Ghi chi tiết + quy tắc chống hồi quy ở mục "Ghi chú chống hồi quy"
  phía trên.
- 2026-12-23 (tính năng Full-Width Notebook + gap đều): thêm cài đặt
  `notebook.fullWidth` (Settings → Editor → Notebook, `Setting::NotebookFullWidth`, locale
  en-US + zh-CN); bật thì `total = available`, tắt giữ `MAX_WIDTH = 940`. Sửa vị trí card để
  căn giữa theo chính card, hai khoảng trống trái/phải bằng nhau (nút chạy vẫn nằm bên trái,
  cửa sổ hẹp giữ tối thiểu chỗ cho nút). Test config/layout 67 pass, settings snapshot 70
  pass, build debug pass; GUI xác nhận bật/tắt full-width hoạt động (đã trả config test về cũ).
- 2026-12-23 (sửa animation notebook lần 2 — full-width): phát hiện khi bật full-width,
  animation sidebar/terminal đổi `content.w` làm `card_width` đổi mỗi frame → `structural_stale`
  mỗi frame → rebuild toàn bộ notebook + xoá ảnh → cảm giác low FPS. Thêm
  `App::layout_width_animating()` (sidebar/terminal motion) và nhánh defer trong
  `view/preview/notebook.rs`: trong animation giữ `cache.width`, `cache.gutter`,
  `cache.content_left` cũ; hết animation mới reflow 1 lần. Mở `Clock::stopped` cho mọi nền
  tảng khi `cfg(test)`. Thêm test
  `notebook_full_width_defers_reflow_during_width_animation`; `cargo fmt --all`,
  `cargo test --locked -p winc-app --lib notebook` → **34/34 pass**. Chưa build lại release
  để đo FPS; chưa xem trực tiếp animation trên GUI phiên này.
- 2026-12-23 (sửa tiếp animation notebook — live reflow, không hoãn): người dùng báo bản
  hoãn reflow làm animation mượt nhưng ipynb chỉ cập nhật sau khi hết animation, terminal
  bên phải đè lên thành phần ipynb. Đã bỏ `layout_width_animating`/nhánh defer; quay lại
  reflow mỗi frame theo `content.w` hiện tại. Để reflow đủ nhanh, thêm cache
  `NotebookPreview.outputs: Vec<Option<Vec<CachedOutput>>>` (output gốc +
  `Rendered` + `Arc<Picture>`) để bỏ `render_output` (HTML→Markdown) và decode ảnh khi output
  không đổi; giữ `images` khi chỉ đổi width/base/style (chỉ clear khi đổi doc/notebook/
  `live_version`). Đo debug ASL_Model: rebuild+draw 37.9ms → 18.0ms (draw cache 15.8ms),
  tức chi phí thêm ~2ms debug/frame. Test đổi thành
  `notebook_full_width_reflows_live_during_width_animation` + thêm
  `notebook_output_render_cache_reused_across_width_changes`; `cargo test --locked -p winc-app --lib notebook`
  → **35/35 pass**; `cargo fmt --all`. Chưa build release/đo FPS GUI.
- 2026-12-23 (P2 — hoàn tất Phase 3, 3.1–3.7): hoàn thiện command mode + parity notebook:
  (3.1) `selected`/`selection_anchor`, chọn cell bằng click, Shift/Ctrl+click và viền/tô vùng chọn;
  (3.2) phím command mode `j/k`, ↑/↓, Shift+↑/↓, `J/K`, Esc, `a`/`b`, `dd` (2s), `m`/`y`,
  `l`/`L` (đưa `hidden_line_numbers` vào `ui_state_hash` để rebuild cache), Enter sửa;
  (3.3) `Alt+↑/↓` và clipboard nội bộ cell giữ kind/source/metadata; (3.4) Ctrl+Enter,
  Shift+Enter, Alt+Enter, Ctrl+Shift+Enter/R/I; (3.5) find quét source + Markdown render
  (map nguồn, khử trùng với source) + output text (bỏ ANSI, HTML→Markdown, Markdown/JSON/plain,
  traceback/error), nút lọc phần trên find bar với chu kỳ All→Source→Rendered→Output; điều hướng
  output chỉ chọn cell/không mở edit, replace chỉ áp dụng source; (3.6) kéo thả cell bằng grip
  (chọn khối, vẽ đường chèn), sort asc/desc, remove duplicate/blank lines, trim trailing
  whitespace, jump to bracket, column select dùng `winc_core::transform` áp thành một bước undo.
  Kiểm chứng: `cargo test --locked -p winc-app --lib notebook` → **43/43 pass** (thêm test app cho
  drag/drop, edit action + undo, find rendered/output/filter/replace); full
  `cargo test --locked -p winc-app --lib` → **448 passed, 0 failed, 6 ignored**;
  `cargo fmt --all`; `cargo build --locked -p winc` thành công, không cảnh báo. GUI smoke trên
  `train_minimal.ipynb` (không lưu): command mode `j` chọn cell viền xanh, Shift+↓ chọn 2 cell,
  Ctrl+F `import` 1/12, nút lọc đổi trạng thái active và hiển thị "No results" ở phần không có
  match rồi quay lại All 1/12. Đã tắt `winc.exe`; chưa build release/đo FPS lại phiên này.
  Đã tick 3.1–3.7. Working tree chưa commit/push.
- 2026-12-24: Người dùng chốt phạm vi — **dừng phát triển tính năng**, không làm P3; chỉ sửa
  lỗi, tối ưu hiệu năng và trải nghiệm người dùng. Đã viết lại Phase 4 thành "Ổn định" (4.1 bug
  bash, 4.2 hiệu năng/FPS/RAM, 4.3 cảm giác dùng, 4.4 hồi quy + báo cáo) và thay phần hướng dẫn
  phiên sau; thêm quyết định #5. Chưa sửa code trong phiên này. Việc kế tiếp: 4.1/4.2 — build
  release, đo lại FPS + RAM sau Phase 3, rà lỗi các luồng cơ bản.
- 2026-12-24 (bỏ kéo thả cell bằng grip): người dùng yêu cầu bỏ tính năng 6 chấm kéo thả
  (vô dụng). Gỡ grip khỏi `CellSlot`/vẽ, bỏ nhánh bắt click grip, `notebook_move_cells_to`,
  `notebook_drop_target_at`, `notebook_drag_move`, `notebook_finish_move`, `notebook_drag_target`,
  biến thể `Drag::NotebookMove` (app.rs, mouse/drag.rs, mouse.rs), đường chèn khi kéo, test
  `notebook_drag_moves_cell_to_drop_target`. `cargo fmt --all`; `cargo test --locked -p winc-app
  --lib notebook` → **42/42 pass**; `cargo build --locked -p winc` thành công, không cảnh báo.
  Cập nhật `docs/notebook-bugfix-log.md` (NB-007 = đã loại bỏ). Lưu ý: đo release tạm thời
  trước đó (ASL_Model, fullWidth=true, 24× Ctrl+B) cho p50 ~15.6ms, p95 ~18ms, 28–35/122
  slow frame — vượt ngân sách 16.67ms; cần đo và tối ưu tiếp ở 4.2 sau khi bỏ grip.
- 2026-12-24 (NB-009 — nhãn `[n]`): căn giữa riêng `[n]` dưới tâm nút Run trong
  `view/preview/notebook.rs`, dấu ✓ vẽ bên phải thay vì căn giữa cả cụm. Kiểm chứng GUI
  bằng notebook tạm (`[2]` thẳng dưới nút Run); test notebook 43/43 pass; rebuild debug
  bằng `build.sh`.
- 2026-12-24 (NB-008 — kernel cwd): sửa lỗi cell `Path("../data/...")` báo sai đường dẫn.
  `kernel_working_dir` giờ trả thư mục chứa notebook (`notebook_dir.or(root)`), giống
  Jupyter/Zed; logic tìm gốc project cũ tách sang `project_root` chỉ dùng khi tạo `.venv`.
  Thêm test `kernel_working_dir_is_notebook_folder`; `cargo test --locked -p winc-app --lib
  notebook` → **43/43 pass**; `cargo build --locked -p winc` thành công; GUI (project tạm có
  `.git` ở gốc, notebook trong `notebooks/`): `CWD: ...\notebooks`, `Path("../data/a.csv")`
  → `True`. Đã dọn file tạm, tắt winc.exe.
- 2026-12-24: Tạo `docs/notebook-bugfix-log.md` — nhật ký lỗi đã sửa (NB-001…NB-007) kèm triệu
  chứng, nguyên nhân gốc, cách sửa, file/hàm, test canh gác, hành vi có chủ đích (đừng nhầm là
  lỗi), sửa kỳ vọng test, mục đang mở và mẫu ghi lỗi mới. Đã link ở đầu `plan.md`.
- 2026-12-24 (NB-010/NB-011 — scrollbar + cuộn mượt): thanh cuộn phải của notebook
  trước chỉ vẽ, không nhận chuột. Thêm `Scrollbar::Notebook`, lưu `(track, thumb)` vào
  `NotebookLayout.scrollbar`, hit-test trong `scrollbar_at`, xử lý kéo/click track trong
  `drag.rs`; test `notebook_scrollbar_can_be_dragged` (notebook 44/44). Tối ưu vẽ code:
  token đổi sang byte offset một lần khi build cache, `draw_tokens` dùng `text_in` trên
  cả dòng, bỏ `slice_chars` O(n²), số dòng dùng bộ đệm + `cw` thay `format!`/`measure`.
  Debug scroll `ASL_Model` 20 notch: `draw_p50_ms` 27.08 → 11.27. GUI xác nhận kéo thumb
  cuộn đúng. `cargo test --locked -p winc-app --lib` → 449 passed, 0 failed, 6 ignored.
- 2026-12-24 (NB-010 bổ sung + setting ẩn nút cửa sổ): thanh cuộn output bị cắt trong
  cell giờ cuộn được bằng con lăn (hover trong thân output) và kéo/click thumb; thêm
  `OutputScrollBar` + `Scrollbar::NotebookOutput`, thumb đổi màu khi hover/kéo; thanh cuộn
  chính cũng đổi màu khi hover/kéo. Thêm setting `Hide Window Buttons`
  (`ui.hideWindowControls`, trang Appearance, chỉ ẩn 3 nút min/max/close của title bar
  tự vẽ) trong winc-config, winc-layout settings, switches, title_bar và i18n en-US/zh-CN.
  Test notebook **45/45 pass**; GUI: bật setting thì 3 nút biến mất, tắt lại bình thường
  (đã xóa key khỏi config sau khi thử).
- 2026-12-24: build release cuối (`cargo build --release --locked -p winc`) thành công (9m52s);
  debug `D:\Linux\WinC	arget\debug\winc.exe` và release `Winc	argetelease\winc.exe`
  đều đã gồm NB-007…NB-011, cuộn output và setting ẩn nút cửa sổ. Full test
  `cargo test --locked -p winc-app --lib` → 450 passed, 0 failed, 6 ignored. Đã tắt winc,
  khôi phục config và dọn ảnh/log tạm.
- 2026-12-25 (NB-012…NB-014 — rà soát còn lỗi): sửa 3 lỗi phát hiện khi review.
  (1) NB-012: `notebook_insert_text` (IME) so `revision()` trước/sau rồi gọi
  `notebook_after_edit(changed)` để tăng `live_version`, chữ IME hiện ngay.
  (2) NB-013: `KernelClient::shutdown` gửi thẳng lệnh `shutdown` (trước đây `ended = true`
  chặn `send` nên helper không nhận được), đợi helper thoát tối đa 3s rồi mới kill;
  `kernel_helper.py` gọi `shutdown_kernel(now=True)` ngay cả khi đang chạy cell và thoát
  sạch; script tạm đặt tên riêng từng kernel và được xoá khi đóng/spawn lỗi.
  (3) NB-014: `base64::decode` dừng giải mã ở ký tự `=` đầu tiên, khớp vòng đếm kích thước;
  thêm test `stops_decoding_at_padding`.
  (4) NB-015: `change_case` quy đổi vị trí con trỏ theo số ký tự sang chuỗi mới để luôn nằm
  trên char boundary; bổ sung kiểm tra trong `change_case_selection_caret_and_multi`.
  `cargo fmt --all`; `cargo test --locked -p winc-notebook base64` → 5 passed;
  `cargo test --locked -p winc-app --lib notebook` → **45/45 pass**. Chưa kiểm chứng GUI.
- 2026-12-25 (NB-016/NB-017 — tiếp tục rà lỗi + giao diện người dùng):
  (1) NB-016: `notebook_replace_all` chỉ thay khi bộ lọc Find gồm Source (qua mới thêm
  `FindPartFilter::includes` thành `pub(crate)`), ngược lại báo `editor-replace-none`;
  nút Replace/Replace All trong `view/find_bar.rs` mờ khi bộ lọc không gồm Source; thêm test
  `notebook_replace_all_respects_part_filter`.
  (2) NB-017: thêm `notebook_ensure_caret_visible` để tự cuộn notebook giữ con trỏ trong
  vùng nhìn thấy khi gõ, di chuyển con trỏ, bắt đầu sửa, kéo chọn và IME; gọi trong
  `notebook_after_edit`, nhánh edit của `notebook_key`, `notebook_start_edit`,
  `notebook_drag_select`; thêm test `notebook_edit_scrolls_caret_into_view`.
  `cargo fmt --all`; `cargo test --locked -p winc-app --lib notebook` → **47/47 pass**.
  Chưa kiểm chứng GUI (tự cuộn ô dài, nút Replace mờ theo bộ lọc).
- 2026-12-25 (NB-018…NB-020 — rà thêm lỗi còn sót):
  (1) NB-018: danh sách chọn Python chỉ vẽ số hàng vừa khung, cuộn theo mục đang chọn,
  thêm hover và không để hàng đè nút tạo `.venv`; phím khác khi danh sách mở chỉ đóng
  danh sách, không chạy lệnh ô. Test `notebook_runtime_picker_scrolls_and_keeps_rows_above_venv_button`,
  `notebook_picker_other_keys_close_without_cell_action`.
  (2) NB-019: thêm `notebook_remap_kernel_cells` để cập nhật ô đang chạy/hàng đợi khi
  chèn/xoá/di chuyển/paste/đổi loại ô; xoá thêm `output_scroll`/`output_drag_cell` khi reset
  trạng thái output. Test `notebook_cell_edits_keep_kernel_cell_indices_in_sync`.
  (3) NB-020: helper gửi `id` kèm stream/display/error/clear; `poll_kernel` chỉ nhận sự kiện
  khớp `running.id` để output cũ không gắn vào ô mới. Test `output_events_keep_execution_id`.
  `cargo fmt --all`; `cargo test --locked -p winc-app --lib notebook` → **51/51 pass**.
  Chưa kiểm chứng GUI và chưa chạy kernel Python thật.
- 2026-12-25 (NB-021 — Undo/Redo khi đang chạy):
  `notebook_undo` giờ lưu snapshot notebook trước khi đổi văn bản, parse snapshot sau khi kernel
  có running/queue, rồi ánh xạ `running.cell` và hàng đợi; ưu tiên cell `id`, với file cũ chỉ
  nhận khớp nội dung duy nhất và bỏ theo dõi khi mơ hồ thay vì đoán. Thêm test
  `notebook_undo_redo_keep_kernel_cell_indices_in_sync` cho insert + move, undo + redo.
  Test riêng thất bại trước sửa (`Some(3)` thay vì `Some(2)`), sau sửa pass;
  `cargo fmt --all`; `cargo test --locked -p winc-app --lib notebook` → **52/52 pass**.
  Chưa kiểm chứng GUI và chưa chạy kernel Python thật; chưa commit/push.
- 2026-12-25 (NB-022…NB-024 — hoàn tất các sửa trước):
  rapid undo/redo dùng snapshot tươi; `ensure_caret_visible` không cuộn cộng dồn khi gọi lặp;
  draw dùng `mem::take` cho queue và `digits` thay vì tạo chuỗi số dòng. Các test tương ứng
  `notebook_rapid_undo_redo_uses_fresh_kernel_snapshot`, `notebook_edit_scrolls_caret_into_view`,
  `notebook_draw_preserves_kernel_queue` đều pass.
- 2026-12-25 (NB-025…NB-030 — rà cache/kernel/UX):
  tách `output_version` khỏi source-only `live_version` để invalidate ảnh đúng; khóa ảnh dùng
  chỉ số output gốc; ensure caret sau reflow; giữ delta wheel dư; không lấy mất queue request
  khi chưa có client; undo idle luôn cập nhật parsed snapshot. Thêm các test NB-025…NB-030
  trong `app/snapshot/notebook.rs`; `cargo fmt --all` pass;
  `cargo test --locked -p winc-app --lib notebook` → **59/59 pass**.
  `cargo build --locked -p winc` pass sau khi đóng `winc.exe` theo yêu cầu để giải phóng
  `target/debug/winc.exe`. Full lib: **463 pass, 1 fail, 6 ignored**; fail là timeout
  `deeply_nested_documents_lay_out_and_paint` khi chạy song song, test chạy riêng đã pass.
  GUI smoke (instance/config tạm): paste 40 dòng rồi caret ở dòng 60 vẫn visible sau reflow;
  undo khi kernel idle đã bỏ paste; ảnh output của ô khác vẫn hiển thị. Kernel thật chưa chạy
  được vì Python thiếu `jupyter_client`; redo và wheel output chưa xác nhận GUI. Đã đóng Winc
  và dọn toàn bộ file tạm; chưa đo FPS release, chưa commit/push.
- 2026-12-25 (NB-031…NB-034 — rà correctness còn mở): sửa CRLF trong line bounds/caret và
  giữ kiểu newline khi Enter; ánh xạ caret sau đổi case theo prefix để không nằm giữa grapheme;
  remap collapse/expand, hidden lines, selection/focus/output scroll khi undo/redo; bật IME cho
  notebook cell và vẽ preedit/candidate area. Thêm 4 regression test;
  `cargo test --locked -p winc-app --lib notebook` → **63/63 pass**. `cargo fmt --all` sẽ chạy
  lại cuối phiên.
  Đã xác nhận Python 3.11 có `jupyter_client 8.7.0` + `ipykernel 7.1.0` ở user site-packages;
  venv tạm/PYTHONPATH import được khi dùng isolated APPDATA. `cargo fmt --all` pass và notebook
  test chạy lại sau fmt → **63/63 pass**. GUI kernel thật: helper trả `ready → stream → done`;
  GUI `print('kernel-ok')` hiển thị output và `[1]`; redo bằng `Ctrl+Shift+Z` pass (preset đang
  dùng `Ctrl+Y` là DeleteLine); xóa cell đang sleep rồi chạy cell mới chỉ hiển thị `new`, không
  có output cũ. Chưa kiểm tra IME GUI/CRLF/Unicode, chưa đo FPS release; full lib single-threaded
  → **468 pass, 0 fail, 6 ignored**. `cargo build --locked -p winc` pass (17.07s); chưa commit/push.
- 2026-12-25 (NB-035…NB-037 — queue/cache/click output): `notebook_queue_run_all` dùng HashSet
  một lần thay vì quét queue cho từng cell; `cache_pixels_in` trừ entry cũ, từ chối ảnh quá limit;
  click output code/raw chỉ chọn cell thay vì vào edit. Thêm 4 regression test; `cargo fmt --all`
  pass và notebook test sau fmt → **67/67 pass**. Đã revert ý định đổi draw queue sang HashSet
  mỗi frame để tránh allocation; cần đo release riêng. Full lib single-threaded → **472 pass, 0 fail,
  6 ignored**. `cargo build --locked -p winc` pass (51.05s); chưa commit/push.
- 2026-12-25 (kiểm chứng GUI + đo release NB-021…NB-037): `cargo build --release --locked -p winc`
  thành công 15m14s. Bench release 300 frame: ASL_Model lần 1 p50 2.60/p95 3.39/max 16.61 ms,
  lần 2 p50 2.53/p95 3.47/max 15.92 ms; train_minimal p50 2.16/p95 3.10/max 19.93 ms (một frame
  max vượt 16.67 ms, p95 dưới ngưỡng). GUI release cửa sổ: kernel Python 3.11 thật hiện
  `kernel-ok` `[1]`; paste 40 dòng caret visible; Ctrl+Z/Ctrl+Shift+Z undo/redo đúng; Enter+save
  giữ CRLF; Unicode `Xin chào 🌍` đúng trong GUI và JSON; wheel output 200 dòng cuộn xuống/up đúng.
  RAM idle 30.28 MB WorkingSet / 10.05 MB Private / 358 handles; khi cuộn liên tục dao động
  33.3–39.6 / 11.32–17.09 MB rồi về baseline, không tăng dần. Chưa xác nhận IME candidate window,
  Clear Outputs khi cell đang chạy và wheel runtime picker (wheel không đổi hiển thị). `WINC_FRAME_LOG=1`
  GUI thường không có log được capture; FPS kết luận từ bench release. Đã cập nhật
  `docs/notebook-bugfix-log.md`; chưa commit/push.
- 2026-12-25 (NB-038 — tooltip notebook): thống nhất toolbar `.ipynb` với hệ thống tooltip
  chung của các nút UI: hover đúng `NotebookButton`, delay 500 ms + fade, tooltip neo theo
  `Rect` nút và đặt `Below`, không còn hiện ngay/bám chuột. Giữ `tip_hidden`, output menu và
  runtime picker không hiện tooltip; nút mờ vẫn có ID dự phòng. Thêm test
  `notebook_toolbar_tips_use_shared_delay_and_button_anchor`; `cargo fmt --all` pass,
  notebook **68/68 pass**, full lib single-threaded **473 passed, 0 failed, 6 ignored**,
  `cargo build --locked -p winc` pass. GUI debug đã xác nhận hover 200 ms chưa hiện tooltip,
  800 ms hiện `Add Markdown cell` cố định dưới nút; chưa đo lại release. Chưa commit/push.
- 2026-12-25 (NB-039 — gutter notebook): theo lựa chọn của người dùng, bỏ tick/x cạnh `[n]`;
  thêm `RunButtonIcon`/`run_button_icon` để vẽ `Check`/`Close` **trong nút chạy**, `[n]` chỉ nằm
  một mình bên dưới và khoảng cách nút → chữ là 7 px. Cách căn tick cạnh `[n]` trước đó đã bị
  người dùng yêu cầu thay. Thêm test `execution_label_spaces_button_and_run_icon_uses_button`;
  notebook **69/69 pass**, full lib single-threaded **474 passed, 0 failed, 6 ignored**.
  Build debug riêng `target/tooltip-debug2` thành công trong 7m55s; GUI debug đã xác nhận tick
  nằm trong nút chạy và `[1]` chỉ nằm một mình bên dưới. Đã dừng process tạm PID `2132` và dọn
  file/target tạm. Chưa đo lại release; chưa commit/push.
- 2026-12-26 (NB-040 — hover nút chạy notebook): người dùng yêu cầu hover phải hiện Play thay vì
  giữ tick/x. Thêm tham số `hover` vào `run_button_icon`; hover luôn trả `Play` và dùng
  `text_on_accent`, không hover giữ trạng thái cũ. Mở rộng test
  `execution_label_spaces_button_and_run_icon_uses_button` cho ô thành công/lỗi khi hover.
  Notebook test pass, full lib single-threaded **474 passed, 0 failed, 6 ignored**;
  `cargo fmt --all` và `diff --check` pass. Release build thành công trong **10m34s**.
  Đã tạo `release/out/Winc-0.3.1030-windows-x64-setup-new.exe`; `7z` xác nhận `winc.exe` trong
  setup khớp SHA256 với `target/release/winc.exe`. Chưa kiểm chứng GUI hover trên release,
  chưa cài setup; chưa commit/push.
