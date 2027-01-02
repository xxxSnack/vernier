//! 原生 GPUI Markdown 渲染组件：支持块级结构与可自然折行的行内样式。
//!
//! 行内元素使用 `gpui::StyledText` + `HighlightStyle` + `font_family_overrides`，
//! 确保 `**加粗**`、`*斜体*`、`` `代码` ``、`[链接](url)` 在长中文段落中自然折行且不残留原始符号。

use crate::theme::Theme;
use gpui::prelude::*;
use gpui::{div, px, rgb, Div, FontStyle, FontWeight, HighlightStyle, SharedString, StyledText};
use std::ops::Range;

/// 行内样式片段类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanKind {
    Bold,
    Italic,
    Code,
    Link,
}

/// 解析后的单段纯文本及对应 UTF-8 字节范围高亮。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedInline {
    pub text: String,
    pub spans: Vec<(Range<usize>, SpanKind)>,
}

impl ParsedInline {
    /// 按字符数安全截断并保留有效字节范围内的样式片段（不会截断半个 `**` 符号）。
    pub fn truncated(&self, max_chars: usize) -> (ParsedInline, bool) {
        if self.text.chars().count() <= max_chars {
            return (self.clone(), false);
        }
        let cut_byte = self
            .text
            .char_indices()
            .nth(max_chars)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        let mut out = self.text[..cut_byte].to_string();
        out.push('…');
        let spans = self
            .spans
            .iter()
            .filter_map(|(r, k)| {
                if r.start >= cut_byte {
                    return None;
                }
                let end = r.end.min(cut_byte);
                if end > r.start {
                    Some((r.start..end, *k))
                } else {
                    None
                }
            })
            .collect();
        (ParsedInline { text: out, spans }, true)
    }
}

/// 块级 Markdown AST。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    BulletItem(String),
    OrderedItem { number: String, text: String },
    Quote(String),
    CodeBlock { lang: String, code: String },
    Rule,
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
}

fn is_emphasis_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 判断位置 `idx` 的单个 `*` 是否像普通数学乘号（两侧为空白或数字/括号且非闭合词）。
fn is_math_asterisk(chars: &[char], idx: usize) -> bool {
    let prev = idx.checked_sub(1).map(|i| chars[i]);
    let next = chars.get(idx + 1).copied();
    match (prev, next) {
        (Some(p), Some(n)) if p.is_whitespace() && n.is_whitespace() => true,
        (Some(p), Some(n)) if p.is_ascii_digit() && n.is_ascii_digit() => true,
        (None, Some(n)) if n.is_whitespace() => true,
        (Some(p), None) if p.is_whitespace() => true,
        _ => false,
    }
}

/// 解析行内 Markdown：`*`、`**`、`__`、`` `code` ``、`[label](url)`。
pub fn parse_inline(input: &str) -> ParsedInline {
    let chars: Vec<char> = input.chars().collect();
    let mut text = String::with_capacity(input.len());
    let mut spans: Vec<(Range<usize>, SpanKind)> = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        // 转义符 \* \` \[
        if chars[i] == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if matches!(next, '*' | '_' | '`' | '[' | ']' | '\\') {
                text.push(next);
                i += 2;
                continue;
            }
        }

        // 行内代码 `code`
        if chars[i] == '`' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '`') {
                let end = i + 1 + end_rel;
                if end > i + 1 {
                    let start_byte = text.len();
                    for &c in &chars[i + 1..end] {
                        text.push(c);
                    }
                    let end_byte = text.len();
                    spans.push((start_byte..end_byte, SpanKind::Code));
                    i = end + 1;
                    continue;
                }
            }
        }

        // 链接 [label](url)
        if chars[i] == '[' {
            if let Some(close_bracket_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close_bracket = i + 1 + close_bracket_rel;
                if chars.get(close_bracket + 1) == Some(&'(') {
                    if let Some(close_paren_rel) =
                        chars[close_bracket + 2..].iter().position(|&c| c == ')')
                    {
                        let close_paren = close_bracket + 2 + close_paren_rel;
                        if close_bracket > i + 1 && close_paren > close_bracket + 2 {
                            let start_byte = text.len();
                            for &c in &chars[i + 1..close_bracket] {
                                text.push(c);
                            }
                            let end_byte = text.len();
                            spans.push((start_byte..end_byte, SpanKind::Link));
                            i = close_paren + 1;
                            continue;
                        }
                    }
                }
            }
        }

        // 加粗 **...** 或 __...__
        if (chars[i] == '*' || chars[i] == '_') && chars.get(i + 1) == Some(&chars[i]) {
            let marker = chars[i];
            let mut j = i + 2;
            let mut found = None;
            while j + 1 < chars.len() {
                if chars[j] == marker && chars[j + 1] == marker && j > i + 2 {
                    // 避免 `__foo__` 误伤标识符中间连续下划线
                    let boundary_ok = if marker == '_' {
                        let prev_ok = i
                            .checked_sub(1)
                            .map(|p| !is_emphasis_word_char(chars[p]))
                            .unwrap_or(true);
                        let next_ok = chars
                            .get(j + 2)
                            .map(|n| !is_emphasis_word_char(*n))
                            .unwrap_or(true);
                        prev_ok && next_ok
                    } else {
                        true
                    };
                    if boundary_ok {
                        found = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end) = found {
                let inner: String = chars[i + 2..end].iter().collect();
                if !inner.trim().is_empty() {
                    let start_byte = text.len();
                    let inner_parsed = parse_inline(&inner);
                    text.push_str(&inner_parsed.text);
                    let end_byte = text.len();
                    if end_byte > start_byte {
                        spans.push((start_byte..end_byte, SpanKind::Bold));
                    }
                    i = end + 2;
                    continue;
                }
            }
        }

        // 斜体 *...*
        if chars[i] == '*' && chars.get(i + 1) != Some(&'*') && !is_math_asterisk(&chars, i) {
            if let Some(next_char) = chars.get(i + 1) {
                if !next_char.is_whitespace() {
                    let mut j = i + 1;
                    let mut found = None;
                    while j < chars.len() {
                        if chars[j] == '*'
                            && chars.get(j + 1) != Some(&'*')
                            && !chars[j - 1].is_whitespace()
                            && j > i + 1
                        {
                            found = Some(j);
                            break;
                        }
                        j += 1;
                    }
                    if let Some(end) = found {
                        let inner: String = chars[i + 1..end].iter().collect();
                        if !inner.trim().is_empty() {
                            let start_byte = text.len();
                            text.push_str(&inner);
                            let end_byte = text.len();
                            spans.push((start_byte..end_byte, SpanKind::Italic));
                            i = end + 1;
                            continue;
                        }
                    }
                }
            }
        }

        text.push(chars[i]);
        i += 1;
    }

    ParsedInline { text, spans }
}

/// 剥离单条要点前导的 Markdown 列表标记（`* ` / `- ` / `• ` / `+ `）。
pub fn strip_list_prefix(line: &str) -> &str {
    let s = line.trim_start();
    for prefix in ["- ", "* ", "+ ", "• ", "· "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    s
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let ch = match trimmed.chars().next() {
        Some(c @ ('-' | '*' | '_')) => c,
        _ => return false,
    };
    let count = trimmed.chars().filter(|&c| c == ch).count();
    count >= 3 && trimmed.chars().all(|c| c == ch || c.is_whitespace())
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.starts_with(' ') || rest.starts_with('\t') {
        Some((hashes as u8, rest.trim()))
    } else {
        None
    }
}

fn parse_ordered_item(trimmed: &str) -> Option<(String, String)> {
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    let rest = &trimmed[digits..];
    let after = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix("、"))
        .or_else(|| rest.strip_prefix(") "))?;
    Some((trimmed[..digits].to_string(), after.trim().to_string()))
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return false;
    }
    t.trim_matches('|')
        .split('|')
        .all(|cell| {
            let c = cell.trim();
            !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
        })
}

fn split_table_cells(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|s| s.trim().to_string())
        .collect()
}

/// 将多行 Markdown 文本解析为块级 AST。
pub fn parse_blocks(input: &str) -> Vec<Block> {
    let lines: Vec<&str> = input.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 代码块 ```lang
        if let Some(fence) = trimmed.strip_prefix("```") {
            let lang = fence.trim().to_string();
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() {
                if lines[i].trim().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(Block::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // 水平分隔线
        if is_horizontal_rule(trimmed) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        // 标题
        if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: text.to_string(),
            });
            i += 1;
            continue;
        }

        // Markdown 表格
        if trimmed.contains('|')
            && i + 1 < lines.len()
            && is_table_separator(lines[i + 1])
        {
            let headers = split_table_cells(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() {
                let row_trimmed = lines[i].trim();
                if row_trimmed.is_empty() || !row_trimmed.contains('|') {
                    break;
                }
                rows.push(split_table_cells(row_trimmed));
                i += 1;
            }
            blocks.push(Block::Table { headers, rows });
            continue;
        }

        // 引用块 >
        if let Some(first_quote) = trimmed.strip_prefix('>') {
            let mut q_lines = vec![first_quote.trim_start()];
            i += 1;
            while i < lines.len() {
                if let Some(more) = lines[i].trim().strip_prefix('>') {
                    q_lines.push(more.trim_start());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(q_lines.join("\n")));
            continue;
        }

        // 无序列表
        let is_bullet = ["- ", "* ", "+ ", "• ", "· "]
            .iter()
            .any(|p| trimmed.starts_with(p));
        if is_bullet {
            blocks.push(Block::BulletItem(strip_list_prefix(trimmed).to_string()));
            i += 1;
            continue;
        }

        // 有序列表
        if let Some((number, text)) = parse_ordered_item(trimmed) {
            blocks.push(Block::OrderedItem { number, text });
            i += 1;
            continue;
        }

        // 普通段落（合并连续普通行）
        let mut p_lines = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let nt = lines[i].trim();
            if nt.is_empty()
                || nt.starts_with("```")
                || is_horizontal_rule(nt)
                || parse_heading(nt).is_some()
                || nt.starts_with('>')
                || ["- ", "* ", "+ ", "• ", "· "]
                    .iter()
                    .any(|p| nt.starts_with(p))
                || parse_ordered_item(nt).is_some()
                || (nt.contains('|')
                    && i + 1 < lines.len()
                    && is_table_separator(lines[i + 1]))
            {
                break;
            }
            p_lines.push(nt);
            i += 1;
        }
        blocks.push(Block::Paragraph(p_lines.join("\n")));
    }

    blocks
}

fn build_styled_text(t: Theme, parsed: &ParsedInline, base_color: u32) -> StyledText {
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut font_overrides: Vec<(Range<usize>, SharedString)> = Vec::new();
    let mut code_bg = rgb(t.surface3);
    code_bg.a = if t.is_dark() { 0.85 } else { 0.78 };

    for (range, kind) in &parsed.spans {
        if range.start >= range.end || range.end > parsed.text.len() {
            continue;
        }
        let style = match kind {
            SpanKind::Bold => HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                color: Some(rgb(t.text).into()),
                ..Default::default()
            },
            SpanKind::Italic => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
            SpanKind::Code => {
                font_overrides.push((range.clone(), SharedString::from("JetBrains Mono")));
                HighlightStyle {
                    color: Some(rgb(base_color).into()),
                    background_color: Some(code_bg.into()),
                    ..Default::default()
                }
            }
            SpanKind::Link => HighlightStyle {
                color: Some(rgb(t.accent_text).into()),
                ..Default::default()
            },
        };
        highlights.push((range.clone(), style));
    }

    highlights.sort_by_key(|(r, _)| r.start);
    font_overrides.sort_by_key(|(r, _)| r.start);

    let mut styled = StyledText::new(parsed.text.clone());
    if !highlights.is_empty() {
        styled = styled.with_highlights(highlights);
    }
    if !font_overrides.is_empty() {
        styled = styled.with_font_family_overrides(font_overrides);
    }
    styled
}

/// 渲染单段行内 Markdown（天然支持自动折行与样式高亮）。
pub fn render_inline(t: Theme, text: &str, size_px: f32, color: u32) -> Div {
    let parsed = parse_inline(text);
    render_parsed_inline(t, &parsed, size_px, color)
}

/// 渲染已解析的行内 Markdown（用于安全截断后的卡片预览等场景）。
pub fn render_parsed_inline(t: Theme, parsed: &ParsedInline, size_px: f32, color: u32) -> Div {
    div()
        .w_full()
        .min_w(px(0.))
        .text_size(px(size_px))
        .line_height(px((size_px * 1.62).max(size_px + 6.0)))
        .text_color(rgb(color))
        .child(build_styled_text(t, parsed, color))
}

/// 渲染完整块级 Markdown 文档。
pub fn render_markdown(t: Theme, input: &str, base_size: f32) -> Div {
    let blocks = parse_blocks(input);
    let mut col = div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .w_full()
        .min_w(px(0.));

    for block in blocks {
        match block {
            Block::Heading { level, text } => {
                let (size_px, pt) = match level {
                    1 => (base_size + 4.5, 6.0),
                    2 => (base_size + 2.5, 5.0),
                    3 => (base_size + 1.0, 3.0),
                    _ => (base_size + 0.5, 2.0),
                };
                col = col.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .pt(px(pt))
                        .font_weight(FontWeight::BOLD)
                        .child(render_inline(t, &text, size_px, t.text)),
                );
            }
            Block::Paragraph(text) => {
                col = col.child(render_inline(t, &text, base_size, t.text));
            }
            Block::BulletItem(text) => {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .w_full()
                        .min_w(px(0.))
                        .child(
                            div()
                                .mt(px((base_size * 0.62).max(7.0)))
                                .w(px(4.5))
                                .h(px(4.5))
                                .rounded(px(99.))
                                .bg(rgb(t.accent))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(render_inline(t, &text, base_size, t.text)),
                        ),
                );
            }
            Block::OrderedItem { number, text } => {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(7.))
                        .w_full()
                        .min_w(px(0.))
                        .child(
                            div()
                                .min_w(px(16.))
                                .flex_none()
                                .font_family("JetBrains Mono")
                                .text_size(px((base_size - 0.5).max(10.0)))
                                .line_height(px((base_size * 1.62).max(base_size + 6.0)))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(t.muted))
                                .child(format!("{number}.")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(render_inline(t, &text, base_size, t.text)),
                        ),
                );
            }
            Block::Quote(text) => {
                let mut bg = rgb(t.surface2);
                bg.a = 0.95;
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .min_w(px(0.))
                        .rounded(px(6.))
                        .bg(bg)
                        .overflow_hidden()
                        .child(div().w(px(3.)).flex_none().bg(rgb(t.accent)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .px(px(11.))
                                .py(px(7.))
                                .child(render_inline(t, &text, base_size, t.muted)),
                        ),
                );
            }
            Block::CodeBlock { lang, code } => {
                let mut block_el = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .w_full()
                    .min_w(px(0.))
                    .p(px(10.))
                    .rounded(px(7.))
                    .bg(rgb(t.surface2))
                    .border_1()
                    .border_color(rgb(t.border_soft));
                if !lang.is_empty() {
                    block_el = block_el.child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(9.5))
                            .text_color(rgb(t.faint))
                            .child(lang),
                    );
                }
                block_el = block_el.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .font_family("JetBrains Mono")
                        .text_size(px((base_size - 1.0).max(10.5)))
                        .line_height(px((base_size * 1.48).max(15.0)))
                        .text_color(rgb(t.text))
                        .child(code),
                );
                col = col.child(block_el);
            }
            Block::Rule => {
                col = col.child(div().w_full().h(px(1.)).my(px(4.)).bg(rgb(t.border_soft)));
            }
            Block::Table { headers, rows } => {
                let mut tbl = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w(px(0.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(rgb(t.border_soft))
                    .overflow_hidden();
                let mut head_row = div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .bg(rgb(t.surface2))
                    .border_b_1()
                    .border_color(rgb(t.border_soft));
                for h in &headers {
                    head_row = head_row.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(9.))
                            .py(px(6.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(render_inline(t, h, (base_size - 0.5).max(10.5), t.text)),
                    );
                }
                tbl = tbl.child(head_row);
                for (ri, row) in rows.iter().enumerate() {
                    let mut r_el = div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .when(ri % 2 == 1, |d| d.bg(rgb(t.row_alt)))
                        .when(ri + 1 < rows.len(), |d| {
                            d.border_b_1().border_color(rgb(t.border_soft))
                        });
                    for ci in 0..headers.len() {
                        let cell_text = row.get(ci).map(String::as_str).unwrap_or("");
                        r_el = r_el.child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .px(px(9.))
                                .py(px(5.5))
                                .child(render_inline(
                                    t,
                                    cell_text,
                                    (base_size - 0.5).max(10.5),
                                    t.text,
                                )),
                        );
                    }
                    tbl = tbl.child(r_el);
                }
                col = col.child(tbl);
            }
        }
    }

    col
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bold_italic_code_and_links_without_raw_markers() {
        let parsed = parse_inline("核心：**增持**，参考 *中线* 与 `MA60` 见 [研报](https://example.com)。");
        assert_eq!(parsed.text, "核心：增持，参考 中线 与 MA60 见 研报。");
        assert!(!parsed.text.contains("**"));
        assert!(!parsed.text.contains('`'));
        assert!(!parsed.text.contains("https://"));

        let extracted: Vec<(&str, SpanKind)> = parsed
            .spans
            .iter()
            .map(|(r, k)| (&parsed.text[r.clone()], *k))
            .collect();
        assert_eq!(
            extracted,
            vec![
                ("增持", SpanKind::Bold),
                ("中线", SpanKind::Italic),
                ("MA60", SpanKind::Code),
                ("研报", SpanKind::Link),
            ]
        );
    }

    #[test]
    fn preserves_math_asterisks_and_underscores_inside_identifiers() {
        let parsed = parse_inline("区间 3 * 4 = 12 且 2*3=6，字段 foo_bar_baz 不变。");
        assert_eq!(parsed.text, "区间 3 * 4 = 12 且 2*3=6，字段 foo_bar_baz 不变。");
        assert!(parsed.spans.is_empty());

        let bold_under = parse_inline("注意 __风控约束__ 与 my_var__name");
        assert_eq!(bold_under.text, "注意 风控约束 与 my_var__name");
        assert_eq!(bold_under.spans.len(), 1);
        assert_eq!(&bold_under.text[bold_under.spans[0].0.clone()], "风控约束");
        assert_eq!(bold_under.spans[0].1, SpanKind::Bold);
    }

    #[test]
    fn truncates_inline_parsed_safely_on_chinese_char_boundaries() {
        let parsed = parse_inline("**估值**：PE 11.33，经营现金流充沛且股息率较高");
        let (cut, truncated) = parsed.truncated(10);
        assert!(truncated);
        assert!(cut.text.ends_with('…'));
        assert!(!cut.text.contains("**"));
        for (r, _) in &cut.spans {
            assert!(cut.text.is_char_boundary(r.start));
            assert!(cut.text.is_char_boundary(r.end));
            assert!(r.end <= cut.text.len());
        }
    }

    #[test]
    fn parses_headings_lists_quotes_rules_code_and_tables() {
        let md = "\
## 结论总览

第一段
第二行

* **成长**：营收 +56%
- 现金流充沛
1. 观察 217.27
2. 严控仓位

> 保持纪律

---

```json
{\"rating\": \"增持\"}
```

| 指标 | 数值 |
| --- | --- |
| PE | 11.33 |
";
        let blocks = parse_blocks(md);
        assert_eq!(blocks.len(), 10);
        assert_eq!(
            blocks[0],
            Block::Heading {
                level: 2,
                text: "结论总览".into()
            }
        );
        assert_eq!(blocks[1], Block::Paragraph("第一段\n第二行".into()));
        assert_eq!(blocks[2], Block::BulletItem("**成长**：营收 +56%".into()));
        assert_eq!(blocks[3], Block::BulletItem("现金流充沛".into()));
        assert_eq!(
            blocks[4],
            Block::OrderedItem {
                number: "1".into(),
                text: "观察 217.27".into()
            }
        );
        assert_eq!(
            blocks[5],
            Block::OrderedItem {
                number: "2".into(),
                text: "严控仓位".into()
            }
        );
        assert_eq!(blocks[6], Block::Quote("保持纪律".into()));
        assert_eq!(blocks[7], Block::Rule);
        assert_eq!(
            blocks[8],
            Block::CodeBlock {
                lang: "json".into(),
                code: "{\"rating\": \"增持\"}".into()
            }
        );
        assert_eq!(
            blocks[9],
            Block::Table {
                headers: vec!["指标".into(), "数值".into()],
                rows: vec![vec!["PE".into(), "11.33".into()]],
            }
        );
    }

    #[test]
    fn strips_list_prefixes_cleanly() {
        assert_eq!(strip_list_prefix("* **成长**：良好"), "**成长**：良好");
        assert_eq!(strip_list_prefix("  - 资金面中性"), "资金面中性");
        assert_eq!(strip_list_prefix("• 观察"), "观察");
        assert_eq!(strip_list_prefix("普通文本"), "普通文本");
    }
}
