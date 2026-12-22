//! ANSI 终端输出解析：把 SGR 颜色/样式序列转成带样式的文本，并去掉其余控制序列。
//!
//! 解析结果按行组织（[`StyledText`] → [`StyledLine`] → [`AnsiSpan`]），界面可直接按
//! [`AnsiStyle`] 选颜色和字形。除了 SGR（`ESC [ ... m`）以外，光标移动、清行等序列会被
//! 略过；回车符 `\r` 回到当前行行首覆盖已有内容（进度条常见），`\b` 删除前一个字符，
//! 制表符按 8 列对齐补空格。

/// 终端颜色：调色板索引或 24 位真彩色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnsiColor {
    /// 256 色调色板里的索引：0–7 基本色，8–15 亮色，16–255 扩展色。
    Indexed(u8),
    /// 24 位真彩色 `(r, g, b)`。
    Rgb(u8, u8, u8),
}

/// 一段文本的终端样式；默认是终端前景/背景色、无修饰。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnsiStyle {
    /// 粗体（SGR 1）。
    pub bold: bool,
    /// 暗淡（SGR 2）。
    pub dim: bool,
    /// 斜体（SGR 3）。
    pub italic: bool,
    /// 下划线（SGR 4）。
    pub underline: bool,
    /// 前景色（SGR 30–37、90–97、38）。
    pub fg: Option<AnsiColor>,
    /// 背景色（SGR 40–47、100–107、48）。
    pub bg: Option<AnsiColor>,
}

impl AnsiStyle {
    /// 把所有修饰恢复为默认值（SGR 0）。
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 一段同样式的连续文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsiSpan {
    /// 文本内容，不含控制字符。
    pub text: String,
    /// 样式。
    pub style: AnsiStyle,
}

/// 一行带样式的文本。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyledLine {
    /// 按顺序排列的文本片段；相邻同样式的片段已经合并。
    pub spans: Vec<AnsiSpan>,
}

impl StyledLine {
    /// 这一行是否没有任何可见字符。
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// 把这一行的纯文本追加到 `out`。
    fn push_plain(&self, out: &mut String) {
        for span in &self.spans {
            out.push_str(&span.text);
        }
    }

    /// 删除行尾的一个字符（`\b`）；返回是否删掉了。
    fn pop_char(&mut self) -> bool {
        let Some(span) = self.spans.last_mut() else {
            return false;
        };
        span.text.pop();
        if span.text.is_empty() {
            self.spans.pop();
        }
        true
    }

    /// 当前行的可见字符数（用于制表符对齐）。
    fn width(&self) -> usize {
        self.spans
            .iter()
            .map(|span| span.text.chars().count())
            .sum()
    }

    /// 追加文本到当前行，与末尾同样式的片段合并。
    fn push_text(&mut self, text: &str, style: AnsiStyle) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
            return;
        }
        self.spans.push(AnsiSpan {
            text: text.to_owned(),
            style,
        });
    }
}

/// 多行带样式的文本。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyledText {
    /// 各行；空文本对应一个空行。
    pub lines: Vec<StyledLine>,
}

impl StyledText {
    /// 把不含 ANSI 序列的纯文本按换行拆成文本（保留每一行原样，不解析转义）。
    pub fn plain(text: &str) -> Self {
        let lines = text
            .split('\n')
            .map(|line| {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let mut out = StyledLine::default();
                out.push_text(line, AnsiStyle::default());
                out
            })
            .collect();
        Self { lines }
    }

    /// 是否没有任何可见字符（所有行都是空的）。
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(StyledLine::is_empty)
    }

    /// 取出纯文本：各行片段直接拼接，行与行之间用 `\n` 连接（不含末尾换行）。
    pub fn to_plain(&self) -> String {
        let mut out = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            line.push_plain(&mut out);
        }
        out
    }

    /// 保留前 `max_chars` 个可见字符，返回是否发生了截断。
    ///
    /// `max_chars` 按 Unicode 标量计数，行与行之间的换行也占一个字符额度；截断后丢弃后面的
    /// 行，被截断的那一行保留前缀。
    pub fn truncate(&mut self, max_chars: usize) -> bool {
        let mut budget = max_chars;
        let mut kept: Vec<StyledLine> = Vec::new();
        let mut truncated = false;
        let total = self.lines.len();
        for (index, line) in std::mem::take(&mut self.lines).into_iter().enumerate() {
            let mut spans = Vec::new();
            let mut line_truncated = false;
            for span in line.spans {
                let count = span.text.chars().count();
                if count <= budget {
                    budget -= count;
                    spans.push(span);
                } else {
                    let cut: String = span.text.chars().take(budget).collect();
                    if !cut.is_empty() {
                        spans.push(AnsiSpan {
                            text: cut,
                            style: span.style,
                        });
                    }
                    budget = 0;
                    line_truncated = true;
                    break;
                }
            }
            kept.push(StyledLine { spans });
            if line_truncated {
                truncated = true;
                break;
            }
            if index + 1 < total {
                if budget == 0 {
                    truncated = true;
                    break;
                }
                budget -= 1;
            }
        }
        self.lines = kept;
        truncated
    }
}
/// 去掉文本里的 ANSI 转义序列，返回纯文本。
pub fn strip_ansi(input: &str) -> String {
    parse_ansi(input).to_plain()
}

/// 解析含 ANSI 转义序列的终端文本。
///
/// 换行拆成多行；`\r` 回到行首并覆盖已有内容；不认识的转义序列被略过。
pub fn parse_ansi(input: &str) -> StyledText {
    let mut lines: Vec<StyledLine> = Vec::new();
    let mut current = StyledLine::default();
    let mut style = AnsiStyle::default();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                lines.push(std::mem::take(&mut current));
            }
            '\r' => {
                // `\r\n` 当作普通换行；单独的 `\r` 清掉当前行内容重新写。
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                current = StyledLine::default();
            }
            '\x1b' => {
                match chars.next() {
                    Some('[') => {
                        // CSI：参数字节 0x30–0x3F，中间字节 0x20–0x2F，最后字节 0x40–0x7E。
                        let mut params = String::new();
                        let mut intermediates = String::new();
                        let mut final_byte = None;
                        for next in chars.by_ref() {
                            match next {
                                '\u{40}'..='\u{7e}' => {
                                    final_byte = Some(next);
                                    break;
                                }
                                '\u{20}'..='\u{2f}' => intermediates.push(next),
                                '\u{30}'..='\u{3f}' => params.push(next),
                                _ => break,
                            }
                        }
                        match final_byte {
                            Some('m') if intermediates.is_empty() => {
                                apply_sgr(&params, &mut style);
                            }
                            // `ESC [ K` / `ESC [ 0 K` / `ESC [ 2 K`：擦除当前行。
                            Some('K') if matches!(params.as_str(), "" | "0" | "2") => {
                                current = StyledLine::default();
                            }
                            _ => {}
                        }
                    }
                    Some(']') => {
                        // OSC（标题、超链接等）：跳到 BEL 或 ST（ESC \）。
                        while let Some(next) = chars.next() {
                            if next == '\u{7}' {
                                break;
                            }
                            if next == '\x1b' && chars.peek() == Some(&'\\') {
                                chars.next();
                                break;
                            }
                        }
                    }
                    // 其余的单字符转义（如 `ESC ( B` 字符集选择）略过后续一两个字节。
                    Some('(') | Some(')') | Some('*') | Some('+') | Some('#') => {
                        chars.next();
                    }
                    Some(_) => {}
                    None => {}
                }
            }
            '\x08' => {
                current.pop_char();
            }
            '\t' => {
                let pad = 8 - current.width() % 8;
                let spaces = " ".repeat(pad);
                current.push_text(&spaces, style);
            }
            c if (c as u32) < 0x20 || c == '\u{7f}' => {}
            c => {
                let mut buffer = [0u8; 4];
                current.push_text(c.encode_utf8(&mut buffer), style);
            }
        }
    }
    lines.push(current);
    StyledText { lines }
}

/// 应用一条 SGR 序列（`ESC [ params m`）的参数到 `style`。
fn apply_sgr(params: &str, style: &mut AnsiStyle) {
    let mut codes = params
        .split(';')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Vec<_>>();
    if codes.is_empty() {
        codes.push(Some(0));
    }
    let mut index = 0;
    while index < codes.len() {
        let code = codes[index].unwrap_or(0);
        match code {
            0 => style.reset(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            21 | 22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            30..=37 => style.fg = Some(AnsiColor::Indexed((code - 30) as u8)),
            39 => style.fg = None,
            40..=47 => style.bg = Some(AnsiColor::Indexed((code - 40) as u8)),
            49 => style.bg = None,
            90..=97 => style.fg = Some(AnsiColor::Indexed((code - 90 + 8) as u8)),
            100..=107 => style.bg = Some(AnsiColor::Indexed((code - 100 + 8) as u8)),
            38 | 48 => {
                let color = match codes.get(index + 1).copied().flatten() {
                    Some(5) => {
                        let value = codes.get(index + 2).copied().flatten().unwrap_or(0) as u8;
                        index += 2;
                        Some(AnsiColor::Indexed(value))
                    }
                    Some(2) => {
                        let r = codes.get(index + 2).copied().flatten().unwrap_or(0) as u8;
                        let g = codes.get(index + 3).copied().flatten().unwrap_or(0) as u8;
                        let b = codes.get(index + 4).copied().flatten().unwrap_or(0) as u8;
                        index += 4;
                        Some(AnsiColor::Rgb(r, g, b))
                    }
                    _ => None,
                };
                if let Some(color) = color {
                    if code == 38 {
                        style.fg = Some(color);
                    } else {
                        style.bg = Some(color);
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_round_trips() {
        let text = parse_ansi("hello\nworld");
        assert_eq!(text.lines.len(), 2);
        assert_eq!(text.to_plain(), "hello\nworld");
        assert_eq!(strip_ansi("hello\nworld"), "hello\nworld");
    }

    #[test]
    fn parses_basic_sgr_styles() {
        let text = parse_ansi("\x1b[1;31merror\x1b[0m: ok");
        let line = &text.lines[0];
        assert_eq!(line.spans.len(), 2);
        assert_eq!(line.spans[0].text, "error");
        assert!(line.spans[0].style.bold);
        assert_eq!(line.spans[0].style.fg, Some(AnsiColor::Indexed(1)));
        assert_eq!(line.spans[1].text, ": ok");
        assert_eq!(line.spans[1].style, AnsiStyle::default());
    }

    #[test]
    fn parses_bright_and_extended_colors() {
        let text = parse_ansi("\x1b[92;104mA\x1b[38;5;208mB\x1b[38;2;1;2;3mC\x1b[39mD");
        let spans = &text.lines[0].spans;
        assert_eq!(spans[0].style.fg, Some(AnsiColor::Indexed(10)));
        assert_eq!(spans[0].style.bg, Some(AnsiColor::Indexed(12)));
        assert_eq!(spans[1].style.fg, Some(AnsiColor::Indexed(208)));
        assert_eq!(spans[2].style.fg, Some(AnsiColor::Rgb(1, 2, 3)));
        assert_eq!(spans[3].style.fg, None);
        // 背景色在整段里保持。
        assert_eq!(spans[3].style.bg, Some(AnsiColor::Indexed(12)));
    }

    #[test]
    fn trailing_reset_does_not_create_empty_span() {
        let text = parse_ansi("\x1b[32mok\x1b[0m\n");
        assert_eq!(text.lines.len(), 2);
        assert_eq!(text.lines[0].spans.len(), 1);
        assert!(text.lines[1].is_empty());
    }

    #[test]
    fn carriage_return_overwrites_line() {
        let text = parse_ansi("10%\r50%\r100%\n");
        assert_eq!(text.to_plain().lines().next(), Some("100%"));
    }

    #[test]
    fn handles_backspace_tabs_and_unknown_sequences() {
        assert_eq!(strip_ansi("ab\x08c"), "ac");
        assert_eq!(strip_ansi("a\tb"), "a       b");
        // 光标移动和清行以外的私有序列被忽略。
        assert_eq!(strip_ansi("\x1b[2J\x1b[1Aok\x1b]0;title\x07!"), "ok!");
        assert_eq!(strip_ansi("line\x1b[K"), "");
    }

    #[test]
    fn truncate_counts_chars_and_reports() {
        let mut text = parse_ansi("\x1b[31mabcdef\x1b[0m\nsecond");
        assert!(!text.truncate(100));
        assert_eq!(text.to_plain(), "abcdef\nsecond");
        let mut text = parse_ansi("\x1b[31mabcdef\x1b[0m\nsecond");
        assert!(text.truncate(3));
        assert_eq!(text.to_plain(), "abc");
        let mut text = parse_ansi("abc\ndef");
        assert!(text.truncate(4));
        assert_eq!(text.to_plain(), "abc\n");
        let mut text = parse_ansi("abc\n");
        assert!(!text.truncate(4));
    }

    #[test]
    fn plain_does_not_interpret_escapes() {
        let text = StyledText::plain("a\tb\r\nc");
        assert_eq!(text.lines.len(), 2);
        assert_eq!(text.lines[0].spans[0].text, "a\tb");
        assert_eq!(text.to_plain(), "a\tb\nc");
    }
}
