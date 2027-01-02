//! 通用 UI 组件与图表（canvas 绘制）。保持 KISS：所有页面共享同一套卡片/表格/按钮/图表。

use crate::theme::Theme;
use gpui::prelude::*;
use gpui::{
    canvas, div, font, point, px, quad, rgba, rgb, transparent_black, App, BorderStyle, BoxShadow, Div, ElementId, FontWeight, PathBuilder, SharedString, Stateful, TextRun, Window,
};
use vernier_core::domain::Bar;
use gpui_component::kbd::Kbd;
use gpui_component::skeleton::Skeleton as GcSkeleton;
use gpui_component::tag::Tag;
use gpui_component::text::TextView;

pub fn card_shadow(t: Theme) -> Vec<BoxShadow> {
    if t.is_dark() {
        vec![
            BoxShadow { color: rgba(0x00000066).into(), offset: point(px(0.), px(10.)), blur_radius: px(30.), spread_radius: px(0.), inset: false },
            BoxShadow { color: rgba(0x00000040).into(), offset: point(px(0.), px(2.)), blur_radius: px(6.), spread_radius: px(0.), inset: false },
        ]
    } else {
        vec![
            BoxShadow { color: rgba(0x1317220F).into(), offset: point(px(0.), px(8.)), blur_radius: px(24.), spread_radius: px(0.), inset: false },
            BoxShadow { color: rgba(0x1317220D).into(), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false },
        ]
    }
}

pub fn card(t: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .rounded(px(12.))
        .bg(rgb(t.surface))
        .border_1()
        .border_color(rgb(t.border))
        .shadow(card_shadow(t))
        .overflow_hidden()
}

/// 卡片标题：标题 + 可选副标题；右侧可继续追加徽标/操作。
pub fn section_header(t: Theme, title: &str, sub: Option<&str>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .w_full()
        .min_h(px(22.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(9.))
                .child(div().text_size(px(15.)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).child(title.to_string()))
                .when_some(sub, |d, s| d.child(div().text_size(px(12.)).text_color(rgb(t.faint)).child(s.to_string()))),
        )
}

pub fn page_title(t: Theme, title: &str, sub: &str, right: Option<Div>) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .w_full()
        .mb(px(2.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(12.))
        .child(div().text_size(px(21.)).font_weight(FontWeight::BOLD).text_color(rgb(t.text)).child(title.to_string()))
        .when(!sub.is_empty(), |d| d.child(div().text_size(px(12.5)).text_color(rgb(t.muted)).child(sub.to_string()))),
        )
        .when_some(right, |d, r| d.child(r))
}

pub fn btn(t: Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, primary: bool, disabled: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let bg = if primary { t.accent } else { t.surface2 };
    let fg = if primary { 0xFFFFFF } else { t.text };
    let border = if primary { t.accent } else { t.border_soft };
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(8.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(fg))
        .whitespace_nowrap()
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| {
                    s.bg(rgb(if primary { t.accent_hover } else { t.surface3 }))
                        .border_color(rgb(if primary { t.accent_hover } else { t.border }))
                })
                .active(move |s| s.bg(rgb(if primary { t.accent_hover } else { t.surface2 })))
        })
        .child(label)
}

pub fn icon_btn(t: Theme, id: impl Into<SharedString>, glyph: impl Into<SharedString>) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(31.))
        .h(px(31.))
        .rounded(px(8.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft))
        .text_size(px(14.))
        .text_color(rgb(t.muted))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(t.surface3)).text_color(rgb(t.text)).border_color(rgb(t.border)))
        .active(move |s| s.bg(rgb(t.surface2)))
        .child(glyph.into())
}

/// 圆角筛选/开关芯片。
pub fn chip_btn(t: Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(99.))
        .bg(rgb(if active { t.accent_soft } else { t.surface2 }))
        .border_1()
        .border_color(rgb(if active { t.accent } else { t.border_soft }))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if active { t.accent_text } else { t.muted }))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(if active { t.accent_soft } else { t.surface3 })).text_color(rgb(if active { t.accent_text } else { t.text })))
        .active(move |s| s.bg(rgb(t.surface3)))
        .child(label)
}

/// 页面级页签容器（分段式）。
pub fn tab_bar(t: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(10.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft))
        .flex_wrap()
}

pub fn tab_btn(t: Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(11.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(rgb(if active { if t.is_dark() { t.surface3 } else { t.surface } } else { t.surface2 }))
        .border_1()
        .border_color(rgb(if active { t.accent } else { t.surface2 }))
        .text_size(px(11.5))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(rgb(if active { t.accent_text } else { t.muted }))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(t.surface3)).text_color(rgb(t.text)))
        .active(move |s| s.bg(rgb(t.surface2)))
        .child(label)
}

/// 工具栏内紧凑分段按钮组（周期、区间、副图指标）。
pub fn seg_group(t: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft))
}

pub fn seg_btn(t: Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(9.))
        .py(px(3.5))
        .rounded(px(6.))
        .bg(rgb(if active { t.accent } else { t.surface2 }))
        .text_size(px(11.))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(rgb(if active { 0xFFFFFF } else { t.muted }))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(if active { t.accent_hover } else { t.surface3 })).text_color(rgb(if active { 0xFFFFFF } else { t.text })))
        .active(move |s| s.bg(rgb(if active { t.accent_hover } else { t.surface2 })))
        .child(label)
}

/// 柔和着色徽标：基于 GPUI Component Tag，保留原型中的低饱和底色与同色文字。
pub fn tag(t: Theme, text: impl AsRef<str>, color: u32) -> impl IntoElement {
    let mut bg = rgb(color);
    bg.a = if t.is_dark() { 0.16 } else { 0.09 };
    let mut border = rgb(color);
    border.a = if t.is_dark() { 0.36 } else { 0.24 };
    Tag::custom(bg.into(), rgb(color).into(), border.into())
        .px(px(7.))
        .py(px(2.5))
        .rounded(px(6.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(text.as_ref().to_string())
}

pub fn stat(t: Theme, label: &str, value: impl Into<String>, sub: Option<String>, color: Option<u32>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(11.))
        .flex_1()
        .min_w(px(116.))
        .rounded(px(10.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft))
        .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(label.to_string()))
        .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color.unwrap_or(t.text))).child(value.into()))
        .when_some(sub, |d, s| d.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(s)))
}

/// 扁平指标：放在卡片内，无嵌套卡片边框。
pub fn metric(t: Theme, label: &str, value: impl Into<String>, sub: Option<String>, color: Option<u32>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .flex_1()
        .min_w(px(96.))
        .px(px(10.))
        .py(px(4.))
        .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(label.to_string()))
        .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color.unwrap_or(t.text))).child(value.into()))
        .when_some(sub, |d, s| d.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(s)))
}

pub fn kv(t: Theme, k: &str, v: String, color: Option<u32>) -> Div {
    div()
        .flex()
        .flex_row()
        .justify_between()
        .items_center()
        .w_full()
        .py(px(3.))
        .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(k.to_string()))
        .child(div().text_size(px(12.5)).text_color(rgb(color.unwrap_or(t.text))).child(v))
}

pub fn progress(t: Theme, pct: f64, color: u32) -> Div {
    let pct = pct.clamp(0.0, 100.0) as f32;
    div()
        .w_full()
        .h(px(6.))
        .rounded(px(99.))
        .bg(rgb(t.surface2))
        .overflow_hidden()
        .child(div().h_full().w(gpui::relative(pct / 100.0)).rounded(px(99.)).bg(rgb(color)))
}

pub fn bar_row(t: Theme, label: &str, value_text: &str, pct: f64, color: u32) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .w_full()
        .child(div().w(px(108.)).flex_none().text_size(px(11.5)).text_color(rgb(t.muted)).whitespace_nowrap().child(label.to_string()))
        .child(div().flex_1().min_w(px(40.)).child(progress(t, pct.clamp(0.0, 100.0), color)))
        .child(div().w(px(96.)).flex_none().flex().justify_end().text_size(px(11.)).text_color(rgb(t.text)).whitespace_nowrap().child(value_text.to_string()))
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub text: String,
    pub width: f32,
    pub color: Option<u32>,
    pub flex: bool,
    pub bold: bool,
}

impl Cell {
    pub fn w(text: impl Into<String>, width: f32) -> Self {
        Self { text: text.into(), width, color: None, flex: false, bold: false }
    }
    pub fn flex(text: impl Into<String>) -> Self {
        Self { text: text.into(), width: 0.0, color: None, flex: true, bold: false }
    }
    pub fn color(mut self, c: u32) -> Self {
        self.color = Some(c);
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

pub fn table_header(t: Theme, cols: &[(&str, f32, bool)]) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .px(px(11.))
        .py(px(7.))
        .rounded(px(7.))
        .bg(rgb(t.surface2));
    for (name, width, flex) in cols {
        let mut c = div().text_size(px(11.)).text_color(rgb(t.muted)).font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().pr(px(8.)).child(name.to_string());
        c = if *flex { c.flex_1().min_w(px(0.)) } else { c.w(px(*width)).flex_none().overflow_hidden() };
        row = row.child(c);
    }
    row
}

fn cells_row(t: Theme, cells: &[Cell], zebra: bool) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .px(px(11.))
        .py(px(6.))
        .rounded(px(6.))
        .when(zebra, |d| d.bg(rgb(t.row_alt)));
    for c in cells {
        let mut el = div()
            .text_size(px(12.5))
            .text_color(rgb(c.color.unwrap_or(t.text)))
            .when(c.bold, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(!c.flex, |d| d.whitespace_nowrap().overflow_hidden())
            .pr(px(8.))
            .child(c.text.clone());
        el = if c.flex { el.flex_1().min_w(px(0.)) } else { el.w(px(c.width)).flex_none() };
        row = row.child(el);
    }
    row
}

pub fn table_row(t: Theme, cells: &[Cell], zebra: bool) -> Div {
    cells_row(t, cells, zebra)
}

pub fn table_row_clickable(t: Theme, id: SharedString, cells: &[Cell], zebra: bool) -> Stateful<Div> {
    cells_row(t, cells, zebra)
        .id(id)
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(t.surface2)))
        .active(move |s| s.bg(rgb(t.surface3)))
}

pub fn eid(s: impl Into<String>) -> SharedString {
    SharedString::from(s.into())
}

pub fn field(t: Theme, label: &str, input: gpui::Entity<crate::state::TextInput>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w(px(140.))
        .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(label.to_string()))
        .child(input)
}

pub fn code_block(t: Theme, text: &str) -> Div {
    div()
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border))
        .text_size(px(11.5))
        .line_height(px(18.))
        .text_color(rgb(t.text))
        .child(text.to_string())
}

pub fn markdown_view(t: Theme, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .w_full()
        .min_w(px(0.))
        .text_size(px(12.))
        .line_height(px(19.))
        .text_color(rgb(t.text))
        .child(TextView::markdown(id, text).selectable(true))
}

pub fn empty_state(t: Theme, msg: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .w_full()
        .py(px(24.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(30.))
                .h(px(30.))
                .rounded(px(99.))
                .bg(rgb(t.surface2))
                .border_1()
                .border_color(rgb(t.border_soft))
                .text_size(px(13.))
                .text_color(rgb(t.muted))
                .child("◇"),
        )
        .child(div().text_size(px(12.5)).text_color(rgb(t.muted)).child(msg.to_string()))
}

// ---------------------------------------------------------------------------
// Canvas 图表
// ---------------------------------------------------------------------------

fn paint_chart_text(window: &mut Window, cx: &mut App, text: &str, x: f32, y: f32, color: u32, size_px: f32) {
    let run = TextRun {
        len: text.len(),
        font: font("Manrope"),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(SharedString::from(text.to_string()), px(size_px), &[run], None);
    let _ = line.paint(point(px(x), px(y)), px(size_px + 3.0), gpui::TextAlign::Left, None, window, cx);
}

/// 净值 / 折线图。series = [(values, color)]。带稀疏网格、面积填充与末端圆点。
pub fn line_chart(t: Theme, series: Vec<(Vec<f64>, u32)>, height: f32) -> Div {
    let bg = t.chart_bg;
    let grid = t.grid;
    let muted = t.muted;
    let accent = t.accent;
    div()
        .w_full()
        .h(px(height))
        .rounded(px(9.))
        .bg(rgb(bg))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    let pad_l = 10.0f32;
                    let pad_r = 54.0f32;
                    let pad_t = 10.0f32;
                    let pad_b = 10.0f32;
                    let paint_w = (w - pad_l - pad_r).max(1.0);
                    let paint_h = (h - pad_t - pad_b).max(1.0);
                    let (origin_x, origin_y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    let mut min = f64::INFINITY;
                    let mut max = f64::NEG_INFINITY;
                    for (vals, _) in &series {
                        for v in vals {
                            if v.is_finite() {
                                min = min.min(*v);
                                max = max.max(*v);
                            }
                        }
                    }
                    if !min.is_finite() || !max.is_finite() {
                        return;
                    }
                    if (max - min).abs() < 1e-12 {
                        max = min + 1.0;
                    }
                    let y_of = |v: f64| -> f32 { origin_y + pad_t + paint_h * (1.0 - ((v - min) / (max - min)) as f32) };
                    // 水平网格与右侧刻度
                    for i in 0..=3 {
                        let frac = i as f32 / 3.0;
                        let y = origin_y + pad_t + paint_h * frac;
                        let mut gc = rgb(grid);
                        gc.a = if i == 3 { 0.9 } else { 0.65 };
                        let b = gpui::Bounds { origin: point(px(origin_x + pad_l), px(y)), size: gpui::size(px(paint_w), px(1.0)) };
                        window.paint_quad(quad(b, px(0.), gc, px(0.), transparent_black(), BorderStyle::Solid));
                        let val = max - (max - min) * frac as f64;
                        paint_chart_text(window, cx, &format!("{:.2}", val), origin_x + w - pad_r + 5.0, y - 6.0, muted, 10.0);
                    }
                    // 第一条序列面积填充
                    if let Some((vals, color)) = series.first() {
                        let n = vals.len();
                        if n >= 2 {
                            let last_valid = vals.iter().rposition(|v| v.is_finite());
                            if let Some(li) = last_valid {
                                let x_at = |i: usize| -> f32 { origin_x + pad_l + paint_w * (i as f32 / (n - 1) as f32) };
                                let mut builder = PathBuilder::fill();
                                let first = vals.iter().position(|v| v.is_finite()).unwrap_or(0);
                                let mut started = false;
                                for (i, v) in vals.iter().enumerate().take(li + 1) {
                                    if !v.is_finite() {
                                        continue;
                                    }
                                    let x = x_at(i);
                                    let y = y_of(*v);
                                    if !started {
                                        builder.move_to(point(px(x), px(y)));
                                        started = true;
                                    } else {
                                        builder.line_to(point(px(x), px(y)));
                                    }
                                }
                                if started {
                                    builder.line_to(point(px(x_at(li)), px(origin_y + pad_t + paint_h)));
                                    builder.line_to(point(px(x_at(first)), px(origin_y + pad_t + paint_h)));
                                    builder.close();
                                    if let Ok(path) = builder.build() {
                                        let mut fill = rgb(*color);
                                        fill.a = 0.10;
                                        window.paint_path(path, fill);
                                    }
                                }
                            }
                        }
                    }
                    // 折线
                    for (si, (vals, color)) in series.iter().enumerate() {
                        let n = vals.len();
                        if n < 2 {
                            continue;
                        }
                        let x_at = |i: usize| -> f32 { origin_x + pad_l + paint_w * (i as f32 / (n - 1) as f32) };
                        let mut builder = PathBuilder::stroke(px(if si == 0 { 1.8 } else { 1.3 }));
                        let mut started = false;
                        for (i, v) in vals.iter().enumerate() {
                            if !v.is_finite() {
                                started = false;
                                continue;
                            }
                            let p = point(px(x_at(i)), px(y_of(*v)));
                            if !started {
                                builder.move_to(p);
                                started = true;
                            } else {
                                builder.line_to(p);
                            }
                        }
                        if let Ok(path) = builder.build() {
                            window.paint_path(path, rgb(*color));
                        }
                        if let Some(li) = vals.iter().rposition(|v| v.is_finite()) {
                            let lx = x_at(li);
                            let ly = y_of(vals[li]);
                            let dot = gpui::Bounds { origin: point(px(lx - 2.5), px(ly - 2.5)), size: gpui::size(px(5.0), px(5.0)) };
                            window.paint_quad(quad(dot, px(2.5), rgb(*color), px(0.), transparent_black(), BorderStyle::Solid));
                        }
                    }
                    let _ = accent;
                },
            )
            .size_full(),
        )
}

/// 蜡烛图 + 均线 + 成交量（旧实现，保留备用）。
#[allow(dead_code)]
pub fn candlestick_chart(t: Theme, bars: Vec<Bar>, ma5: Vec<f64>, ma10: Vec<f64>, ma20: Vec<f64>, height: f32) -> Div {
    let bg = t.chart_bg;
    let grid = t.grid;
    let up = t.up;
    let down = t.down;
    let c5 = t.ma5;
    let c10 = t.ma10;
    let c20 = t.ma20;
    div()
        .w_full()
        .h(px(height))
        .rounded(px(8.))
        .bg(rgb(bg))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let pad_l = 8.0f32;
                    let pad_r = 8.0f32;
                    let pad_t = 8.0f32;
                    let pad_b = 6.0f32;
                    let plot_w = (w - pad_l - pad_r).max(1.0);
                    let n = bars.len();
                    if n < 2 {
                        return;
                    }
                    let price_h = (h - pad_t - pad_b) * 0.74;
                    let gap = 6.0f32;
                    let vol_h = (h - pad_t - pad_b - price_h - gap).max(10.0);
                    let vol_top = oy + pad_t + price_h + gap;
                    let mut min = f64::INFINITY;
                    let mut max = f64::NEG_INFINITY;
                    for b in &bars {
                        min = min.min(b.low);
                        max = max.max(b.high);
                    }
                    for arr in [&ma5, &ma10, &ma20] {
                        for v in arr.iter() {
                            if v.is_finite() {
                                min = min.min(*v);
                                max = max.max(*v);
                            }
                        }
                    }
                    if !min.is_finite() || !max.is_finite() || (max - min).abs() < 1e-9 {
                        return;
                    }
                    let px_range = (max - min) as f32;
                    let x_of = |i: usize| -> f32 { ox + pad_l + plot_w * (i as f32 + 0.5) / n as f32 };
                    let y_of = |v: f64| -> f32 { oy + pad_t + price_h * (1.0 - ((v - min) as f32) / px_range) };
                    // 网格
                    for i in 0..=4 {
                        let y = oy + pad_t + price_h * i as f32 / 4.0;
                        let b = gpui::Bounds { origin: point(px(ox + pad_l), px(y)), size: gpui::size(px(plot_w), px(1.0)) };
                        window.paint_quad(quad(b, px(0.), rgb(grid), px(0.), transparent_black(), BorderStyle::Solid));
                    }
                    let step = plot_w / n as f32;
                    let body_w = (step * 0.62).max(1.0);
                    let vmax = bars.iter().map(|b| b.volume).fold(0.0_f64, f64::max).max(1.0);
                    for (i, b) in bars.iter().enumerate() {
                        let color = if b.close >= b.open { up } else { down };
                        let x = x_of(i);
                        // 影线
                        let yh = y_of(b.high);
                        let yl = y_of(b.low);
                        let wick = gpui::Bounds { origin: point(px(x - 0.5), px(yh)), size: gpui::size(px(1.0), px((yl - yh).max(1.0))) };
                        window.paint_quad(quad(wick, px(0.), rgb(color), px(0.), transparent_black(), BorderStyle::Solid));
                        // 实体
                        let yo = y_of(b.open);
                        let yc = y_of(b.close);
                        let top = yo.min(yc);
                        let bh = (yo - yc).abs().max(1.0);
                        let body = gpui::Bounds { origin: point(px(x - body_w / 2.0), px(top)), size: gpui::size(px(body_w), px(bh)) };
                        window.paint_quad(quad(body, px(0.), rgb(color), px(0.), transparent_black(), BorderStyle::Solid));
                        // 成交量
                        let vh = (b.volume / vmax) as f32 * vol_h;
                        let vb = gpui::Bounds { origin: point(px(x - body_w / 2.0), px(vol_top + vol_h - vh)), size: gpui::size(px(body_w), px(vh.max(1.0))) };
                        let mut vc = rgb(color);
                        vc.a = 0.55;
                        window.paint_quad(quad(vb, px(0.), vc, px(0.), transparent_black(), BorderStyle::Solid));
                    }
                    // 均线
                    for (arr, color) in [(&ma5, c5), (&ma10, c10), (&ma20, c20)] {
                        if arr.len() != n {
                            continue;
                        }
                        let mut builder = PathBuilder::stroke(px(1.2));
                        let mut started = false;
                        for (i, v) in arr.iter().enumerate() {
                            if !v.is_finite() {
                                started = false;
                                continue;
                            }
                            let x = x_of(i);
                            let y = y_of(*v);
                            if !started {
                                builder.move_to(point(px(x), px(y)));
                                started = true;
                            } else {
                                builder.line_to(point(px(x), px(y)));
                            }
                        }
                        if let Ok(path) = builder.build() {
                            window.paint_path(path, rgb(color));
                        }
                    }
                },
            )
            .size_full(),
        )
}

/// 水平分布条（筹码分布 / 因子评分）。
pub fn hbar_list(t: Theme, items: Vec<(String, f64, Option<String>)>, max: f64, color: u32) -> Div {
    let max = if max > 0.0 { max } else { 1.0 };
    let mut col = div().flex().flex_col().gap(px(3.)).w_full();
    for (label, value, note) in items {
        let pct = (value / max * 100.0).clamp(0.0, 100.0);
        let note_text = note.unwrap_or_else(|| format!("{:.1}", value));
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .w_full()
                .child(div().w(px(58.)).flex_none().text_size(px(11.)).text_color(rgb(t.muted)).child(label))
                .child(
                    div()
                        .flex_1()
                        .h(px(10.))
                        .rounded(px(4.))
                        .bg(rgb(t.surface2))
                        .child(div().h_full().w(gpui::relative((pct / 100.0) as f32)).rounded(px(4.)).bg(rgb(color))),
                )
                .child(div().w(px(52.)).flex_none().text_size(px(11.)).text_color(rgb(t.text)).child(note_text)),
        );
    }
    col
}

/// 情绪计量条：分段发光刻度的 0-100 仪表。
pub fn score_gauge(t: Theme, score: f64, label: &str, sub: &str) -> Div {
    let (color, _) = score_color(t, score);
    let blocks = 36usize;
    let mut track = div().flex().flex_row().gap(px(2.)).w_full().h(px(8.));
    for i in 0..blocks {
        let mid = (i as f64 + 0.5) / blocks as f64 * 100.0;
        let lit = mid <= score.clamp(0.0, 100.0);
        let seg_color = if !lit {
            t.surface3
        } else if mid >= 80.0 {
            t.up
        } else if mid >= 60.0 {
            t.up
        } else if mid >= 40.0 {
            t.warn
        } else {
            t.down
        };
        let mut c = rgb(seg_color);
        if !lit {
            c.a = if t.is_dark() { 0.55 } else { 0.75 };
        }
        track = track.child(div().flex_1().h_full().rounded(px(99.)).bg(c));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(4.))
                        .child(div().text_size(px(30.)).font_weight(FontWeight::BOLD).text_color(rgb(color)).child(format!("{:.0}", score)))
                        .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("/ 100")),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(1.))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(color)).child(label.to_string()))
                        .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(sub.to_string())),
                ),
        )
        .child(track)
        .child(
            div()
                .flex()
                .justify_between()
                .w_full()
                .text_size(px(9.5))
                .text_color(rgb(t.muted))
                .child("0 冰点")
                .child("20")
                .child("40")
                .child("60")
                .child("80")
                .child("100 亢奋"),
        )
}

pub fn score_color(t: Theme, score: f64) -> (u32, &'static str) {
    if score >= 80.0 {
        (t.up, "强烈看多")
    } else if score >= 60.0 {
        (t.up, "看多")
    } else if score >= 40.0 {
        (t.warn, "观望")
    } else if score >= 20.0 {
        (t.down, "谨慎")
    } else {
        (t.down, "看空")
    }
}

/// 水平分隔线。
pub fn divider(t: Theme) -> Div {
    div().w_full().h(px(1.)).bg(rgb(t.border))
}

/// 顶部提示条（演示数据 / 错误）。
pub fn banner(t: Theme, text: &str, color: u32) -> Div {
    let mut bg = rgb(color);
    bg.a = if t.is_dark() { 0.12 } else { 0.07 };
    let mut border = rgb(color);
    border.a = if t.is_dark() { 0.30 } else { 0.20 };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .w_full()
        .px(px(11.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.5))
        .text_color(rgb(color))
        .child(text.to_string())
}

/// 迷你色块图例。
pub fn legend(t: Theme, items: &[(&str, u32)]) -> Div {
    let mut row = div().flex().flex_row().items_center().gap(px(12.)).flex_wrap();
    for (name, color) in items {
        row = row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(div().w(px(8.)).h(px(8.)).rounded(px(2.)).bg(rgb(*color)))
                .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(name.to_string())),
        );
    }
    row
}

// ---------------------------------------------------------------------------
// 图标按钮 / 键盘键帽 / 开关 / 骨架屏 / 下划线页签
// ---------------------------------------------------------------------------

use crate::icons::{icon, Icon};

pub fn icon_btn_i(t: Theme, id: impl Into<SharedString>, kind: Icon) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(34.))
        .h(px(34.))
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(t.border_soft))
        .bg(rgb(t.surface))
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(t.surface2)).border_color(rgb(t.border)))
        .active(move |s| s.bg(rgb(t.surface3)))
        .child(icon(t, kind, 16.0, t.muted))
}

pub fn btn_icon(t: Theme, id: impl Into<SharedString>, kind: Icon, label: impl Into<SharedString>, primary: bool, disabled: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let bg = if primary { t.accent } else { t.surface2 };
    let fg = if primary { 0xFFFFFF } else { t.text };
    let border = if primary { t.accent } else { t.border_soft };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(8.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(fg))
        .whitespace_nowrap()
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(rgb(if primary { t.accent_hover } else { t.surface3 })).border_color(rgb(if primary { t.accent_hover } else { t.border })))
                .active(move |s| s.bg(rgb(if primary { t.accent_hover } else { t.surface2 })))
        })
        .child(icon(t, kind, 15.0, fg))
        .child(label)
}

pub fn kbd(t: Theme, label: &str) -> impl IntoElement {
    Kbd::label(label)
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border))
        .text_size(px(10.))
        .font_family("JetBrains Mono")
        .text_color(rgb(t.muted))
}

pub fn switch(t: Theme, on: bool) -> Div {
    let (bg, knob_x) = if on { (t.accent, 13.0) } else { (t.surface3, 1.0) };
    div()
        .w(px(32.))
        .h(px(18.))
        .flex_none()
        .rounded(px(99.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(if on { t.accent } else { t.border }))
        .relative()
        .child(div().absolute().top(px(1.0)).left(px(knob_x)).w(px(14.)).h(px(14.)).rounded(px(99.)).bg(rgb(0xFFFFFF)))
}

pub fn skeleton(t: Theme, width: f32, height: f32) -> impl IntoElement {
    GcSkeleton::new()
        .w(gpui::relative(width.clamp(0.04, 1.0)))
        .h(px(height))
        .rounded(px(4.))
        .bg(rgb(t.surface3))
}

pub fn skeleton_lines(t: Theme, n: usize) -> Div {
    let ws = [0.92_f32, 0.78, 0.86, 0.64, 0.72, 0.55];
    let mut col = div().flex().flex_col().gap(px(6.)).w_full();
    for i in 0..n {
        col = col.child(skeleton(t, ws[i % ws.len()], 9.0));
    }
    col
}

pub fn underline_tabs(t: Theme) -> Div {
    div().flex().flex_row().items_end().gap(px(2.)).w_full().border_b_1().border_color(rgb(t.border_soft))
}

pub fn underline_tab(t: Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(5.))
        .px(px(11.))
        .pt(px(6.))
        .pb(px(0.))
        .cursor_pointer()
        .child(div().text_size(px(12.5)).font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).text_color(rgb(if active { t.text } else { t.muted })).child(label))
        .child(div().w_full().h(px(2.)).rounded(px(99.)).bg(rgb(if active { t.accent } else { t.surface })))
}

pub fn mono(text: impl Into<String>, size: f32, color: u32) -> Div {
    div().font_family("JetBrains Mono").text_size(px(size)).text_color(rgb(color)).child(text.into())
}

/// 迷你走势（指数卡片 / 自选股）。
pub fn sparkline(t: Theme, values: Vec<f64>, color: u32, height: f32) -> Div {
    let bg = t.chart_bg;
    let grid = t.grid;
    let _ = bg;
    div().w_full().h(px(height)).child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
                if vals.len() < 2 {
                    return;
                }
                let min = vals.iter().cloned().fold(f64::INFINITY, f64::min);
                let max = vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                let span = if (max - min).abs() < 1e-9 { 1.0 } else { max - min };
                let n = vals.len();
                let x_of = |i: usize| ox + 1.0 + (w - 2.0) * i as f32 / (n - 1) as f32;
                let y_of = |v: f64| oy + 2.0 + (h - 4.0) * (1.0 - ((v - min) / span) as f32);
                let mut fill = PathBuilder::fill();
                fill.move_to(point(px(x_of(0)), px(oy + h)));
                for (i, v) in vals.iter().enumerate() {
                    fill.line_to(point(px(x_of(i)), px(y_of(*v))));
                }
                fill.line_to(point(px(x_of(n - 1)), px(oy + h)));
                fill.close();
                if let Ok(path) = fill.build() {
                    let mut c = rgb(color);
                    c.a = 0.12;
                    window.paint_path(path, c);
                }
                let mut b = PathBuilder::stroke(px(1.4));
                for (i, v) in vals.iter().enumerate() {
                    let p = point(px(x_of(i)), px(y_of(*v)));
                    if i == 0 { b.move_to(p); } else { b.line_to(p); }
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, rgb(color));
                }
                let _ = grid;
            },
        )
        .size_full(),
    )
}

/// 半圆情绪仪表盘：分档色带 + 指针 + 中心分数。
pub fn arc_gauge(t: Theme, score: f64, width: f32, height: f32) -> Div {
    let surface3 = t.surface3;
    let accent2 = t.accent2;
    let warn = t.warn;
    let up = t.up;
    let text = t.text;
    let muted = t.muted;
    div().w(px(width)).h(px(height)).child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, cx| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let cx0 = ox + w * 0.5;
                let cy0 = oy + h * 0.82;
                let r = (w * 0.5 - 14.0).min(h * 0.68).max(20.0);
                let thick = (r * 0.17).max(8.0);
                let mut arc = |from: f32, to: f32, rad: f32, color: u32, alpha: f32| {
                    let mut b = PathBuilder::stroke(px(thick));
                    let steps = 40usize;
                    for i in 0..=steps {
                        let frac = i as f32 / steps as f32;
                        let ang = (180.0 + from + (to - from) * frac).to_radians();
                        let p = point(px(cx0 + rad * ang.cos()), px(cy0 + rad * ang.sin()));
                        if i == 0 { b.move_to(p); } else { b.line_to(p); }
                    }
                    if let Ok(path) = b.build() {
                        let mut c = rgb(color);
                        c.a = alpha;
                        window.paint_path(path, c);
                    }
                };
                arc(0.0, 180.0, r, surface3, 0.95);
                arc(0.0, 60.0, r, accent2, 0.95);
                arc(60.0, 120.0, r, warn, 0.95);
                arc(120.0, 180.0, r, up, 0.95);
                let frac = (score.clamp(0.0, 100.0) as f32) / 100.0;
                let ang = (180.0 + 180.0 * frac).to_radians();
                let mut needle = PathBuilder::stroke(px(3.0));
                needle.move_to(point(px(cx0), px(cy0)));
                needle.line_to(point(px(cx0 + r * 0.84 * ang.cos()), px(cy0 + r * 0.84 * ang.sin())));
                if let Ok(path) = needle.build() {
                    window.paint_path(path, rgb(text));
                }
                let dot = gpui::Bounds { origin: point(px(cx0 - 5.0), px(cy0 - 5.0)), size: gpui::size(px(10.0), px(10.0)) };
                window.paint_quad(quad(dot, px(5.0), rgb(surface3), px(2.0), rgb(text), BorderStyle::Solid));
                let s = format!("{:.0}", score);
                paint_chart_text(window, cx, &s, cx0 - s.chars().count() as f32 * 10.0, cy0 - thick - 54.0, text, 34.0);
                paint_chart_text(window, cx, "/100", cx0 + 16.0, cy0 - thick - 20.0, muted, 10.0);
                let _ = oy;
                paint_chart_text(window, cx, "冰点 0", ox + 6.0, cy0 + 8.0, muted, 10.0);
                paint_chart_text(window, cx, "沸腾 100", ox + w - 50.0, cy0 + 8.0, muted, 10.0);
            },
        )
        .size_full(),
    )
}

/// 环形评分图（决策 / 选股 / 因子）。
pub fn ring_gauge(t: Theme, score: f64, size: f32, color: u32, caption: &str) -> Div {
    let track = t.surface3;
    let text = t.text;
    let muted = t.muted;
    let cap = caption.to_string();
    div().flex().flex_row().items_center().gap(px(10.))
        .child(div().w(px(size)).h(px(size)).flex_none().child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    let w = f32::from(bounds.size.width);
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let cx0 = ox + w * 0.5;
                    let cy0 = oy + w * 0.5;
                    let thick = (w * 0.09).max(4.0);
                    let r = w * 0.5 - thick * 0.5 - 1.0;
                    let mut arc = |frac: f32, c: u32, width: f32| {
                        if frac <= 0.0 { return; }
                        let mut b = PathBuilder::stroke(px(width));
                        let steps = 48usize;
                        for i in 0..=steps {
                            let f = frac * i as f32 / steps as f32;
                            let a = (-90.0 + 360.0 * f).to_radians();
                            let p = point(px(cx0 + r * a.cos()), px(cy0 + r * a.sin()));
                            if i == 0 { b.move_to(p); } else { b.line_to(p); }
                        }
                        if let Ok(path) = b.build() {
                            window.paint_path(path, rgb(c));
                        }
                    };
                    arc(1.0, track, thick);
                    arc((score / 100.0).clamp(0.0, 1.0) as f32, color, thick);
                    let s = format!("{:.0}", score);
                    paint_chart_text(window, cx, &s, cx0 - s.chars().count() as f32 * size * 0.14, cy0 - size * 0.12, text, size * 0.30);
                },
            )
            .size_full(),
        ))
        .child(div().flex().flex_col().gap(px(2.))
            .child(div().text_size(px(11.)).text_color(rgb(muted)).child(cap))
            .child(div().text_size(px(11.)).text_color(rgb(color)).font_weight(FontWeight::SEMIBOLD).child("0–100 综合分")))
}

/// 因子雷达图。
pub fn radar_chart(t: Theme, items: &[(String, f64)], size: f32) -> Div {
    let items: Vec<(String, f64)> = items.to_vec();
    let grid = t.grid;
    let accent = t.accent;
    let muted = t.muted;
    div().w(px(size)).h(px(size)).flex_none().child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, cx| {
                let w = f32::from(bounds.size.width);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let n = items.len();
                if n < 3 { return; }
                let cx0 = ox + w * 0.5;
                let cy0 = oy + w * 0.5;
                let r = w * 0.5 - 26.0;
                let pt = |i: usize, val: f64| -> gpui::Point<gpui::Pixels> {
                    let a = (-90.0 + 360.0 * i as f32 / n as f32).to_radians();
                    let rr = r * (val.clamp(0.0, 100.0) / 100.0) as f32;
                    point(px(cx0 + rr * a.cos()), px(cy0 + rr * a.sin()))
                };
                for ring in [0.25_f64, 0.5, 0.75, 1.0] {
                    let mut b = PathBuilder::stroke(px(1.0));
                    for i in 0..=n {
                        let p = pt(i % n, ring * 100.0);
                        if i == 0 { b.move_to(p); } else { b.line_to(p); }
                    }
                    b.close();
                    if let Ok(path) = b.build() { window.paint_path(path, rgb(grid)); }
                }
                for i in 0..n {
                    let mut b = PathBuilder::stroke(px(1.0));
                    b.move_to(point(px(cx0), px(cy0)));
                    let outer = pt(i, 100.0);
                    b.line_to(outer);
                    if let Ok(path) = b.build() { window.paint_path(path, rgb(grid)); }
                }
                let mut fill = PathBuilder::fill();
                let mut line = PathBuilder::stroke(px(1.6));
                for (i, (_, v)) in items.iter().enumerate() {
                    let p = pt(i, *v);
                    if i == 0 {
                        fill.move_to(p);
                        line.move_to(p);
                    } else {
                        fill.line_to(p);
                        line.line_to(p);
                    }
                }
                fill.close();
                if let Ok(path) = fill.build() {
                    let mut c = rgb(accent);
                    c.a = 0.20;
                    window.paint_path(path, c);
                }
                if let Ok(path) = line.build() { window.paint_path(path, rgb(accent)); }
                for (i, (name, _)) in items.iter().enumerate() {
                    let p = pt(i, 118.0);
                    let label: String = name.chars().take(4).collect();
                    let lx = (f32::from(p.x) - ox) - label.chars().count() as f32 * 5.0;
                    let ly = f32::from(p.y) - oy - 5.0;
                    paint_chart_text(window, cx, &label, ox + lx.clamp(0.0, w - 34.0), oy + ly.clamp(0.0, w - 12.0), muted, 9.5);
                }
            },
        )
        .size_full(),
    )
}

/// 资金流柱状图（正值红 / 负值绿）。
pub fn flow_bars(t: Theme, items: Vec<(String, f64)>, height: f32) -> Div {
    let grid = t.grid;
    let up = t.up;
    let down = t.down;
    div().w_full().h(px(height)).child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let n = items.len();
                if n == 0 { return; }
                let max_abs = items.iter().map(|(_, v)| v.abs()).fold(0.0_f64, f64::max).max(1e-9);
                let mid = oy + h * 0.5;
                let half = h * 0.42;
                let step = w / n as f32;
                let bw = (step * 0.56).clamp(2.0, 16.0);
                let mut gb = PathBuilder::stroke(px(1.0));
                gb.move_to(point(px(ox), px(mid)));
                gb.line_to(point(px(ox + w), px(mid)));
                if let Ok(path) = gb.build() { window.paint_path(path, rgb(grid)); }
                for (i, (_, v)) in items.iter().enumerate() {
                    let x = ox + step * (i as f32 + 0.5);
                    let bh = ((v.abs() / max_abs) as f32 * half).max(1.0);
                    let (y, color) = if *v >= 0.0 { (mid - bh, up) } else { (mid, down) };
                    window.paint_quad(quad(
                        gpui::Bounds { origin: point(px(x - bw * 0.5), px(y)), size: gpui::size(px(bw), px(bh)) },
                        px(1.5), rgb(color), px(0.), transparent_black(), BorderStyle::Solid,
                    ));
                }
            },
        )
        .size_full(),
    )
}

/// 回撤面积图（values 为负百分比）。
pub fn drawdown_chart(t: Theme, values: Vec<f64>, height: f32) -> Div {
    let grid = t.grid;
    let down = t.down;
    let muted = t.muted;
    div().w_full().h(px(height)).rounded(px(6.)).bg(rgb(t.chart_bg)).overflow_hidden().child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, cx| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let vals: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
                if vals.len() < 2 { return; }
                let pad_t = 10.0;
                let pad_b = 8.0;
                let pad_r = 46.0;
                let pw = w - 8.0 - pad_r;
                let ph = h - pad_t - pad_b;
                let min = vals.iter().cloned().fold(0.0_f64, f64::min).min(-0.01);
                let y_of = |v: f64| oy + pad_t + ph * ((v / min) as f32).clamp(0.0, 1.0);
                let x_of = |i: usize| ox + 8.0 + pw * i as f32 / (vals.len() - 1) as f32;
                let mut gb = PathBuilder::stroke(px(1.0));
                gb.move_to(point(px(ox + 8.0), px(oy + pad_t)));
                gb.line_to(point(px(ox + 8.0 + pw), px(oy + pad_t)));
                if let Ok(path) = gb.build() { window.paint_path(path, rgb(grid)); }
                let mut fill = PathBuilder::fill();
                fill.move_to(point(px(x_of(0)), px(oy + pad_t)));
                for (i, v) in vals.iter().enumerate() {
                    fill.line_to(point(px(x_of(i)), px(y_of(*v))));
                }
                fill.line_to(point(px(x_of(vals.len() - 1)), px(oy + pad_t)));
                fill.close();
                if let Ok(path) = fill.build() {
                    let mut c = rgb(down);
                    c.a = 0.22;
                    window.paint_path(path, c);
                }
                let mut line = PathBuilder::stroke(px(1.3));
                for (i, v) in vals.iter().enumerate() {
                    let p = point(px(x_of(i)), px(y_of(*v)));
                    if i == 0 { line.move_to(p); } else { line.line_to(p); }
                }
                if let Ok(path) = line.build() { window.paint_path(path, rgb(down)); }
                paint_chart_text(window, cx, &format!("{:.1}%", min), ox + w - pad_r + 4.0, y_of(min) - 6.0, muted, 10.0);
                paint_chart_text(window, cx, "0.0%", ox + w - pad_r + 4.0, oy + pad_t - 5.0, muted, 10.0);
            },
        )
        .size_full(),
    )
}

/// 环形占比图 + 图例。
pub fn donut_chart(t: Theme, items: Vec<(String, f64, u32)>, size: f32) -> Div {
    let total: f64 = items.iter().map(|(_, v, _)| v.max(0.0)).sum::<f64>().max(1e-9);
    let data = items.clone();
    let track = t.surface3;
    let center_pct = if items.len() == 1 { format!("{:.0}%", 100.0) } else { String::new() };
    let center_name = if items.len() == 1 { items[0].0.clone() } else { String::new() };
    let legend = {
        let mut col = div().flex().flex_col().gap(px(4.)).flex_1().min_w(px(80.));
        for (name, v, c) in &items {
            col = col.child(
                div().flex().flex_row().items_center().gap(px(6.))
                    .child(div().w(px(8.)).h(px(8.)).rounded(px(2.)).flex_none().bg(rgb(*c)))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(11.)).text_color(rgb(t.text)).whitespace_nowrap().child(name.clone()))
                    .child(div().font_family("JetBrains Mono").text_size(px(11.)).text_color(rgb(t.muted)).child(format!("{:.1}%", v / total * 100.0))),
            );
        }
        col
    };
    div().flex().flex_row().items_center().gap(px(12.)).w_full()
        .child(div().w(px(size)).h(px(size)).flex_none().child(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    let w = f32::from(bounds.size.width);
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let cx0 = ox + w * 0.5;
                    let cy0 = oy + w * 0.5;
                    let thick = (w * 0.16).max(6.0);
                    let r = w * 0.5 - thick * 0.5 - 1.0;
                    let mut b = PathBuilder::stroke(px(thick));
                    for i in 0..=48 {
                        let a = (i as f32 / 48.0 * 360.0).to_radians();
                        let p = point(px(cx0 + r * a.cos()), px(cy0 + r * a.sin()));
                        if i == 0 { b.move_to(p); } else { b.line_to(p); }
                    }
                    if let Ok(path) = b.build() { window.paint_path(path, rgb(track)); }
                    let mut acc = 0.0_f64;
                    for (_, v, c) in &data {
                        let frac = (v.max(0.0) / total) as f32;
                        if frac <= 0.0 { continue; }
                        let a0 = -90.0 + 360.0 * (acc as f32);
                        acc += v.max(0.0) / total;
                        let mut seg = PathBuilder::stroke(px(thick));
                        let steps = ((frac * 64.0).ceil() as usize).max(2);
                        for i in 0..=steps {
                            let a = (a0 + 360.0 * frac * i as f32 / steps as f32).to_radians();
                            let p = point(px(cx0 + r * a.cos()), px(cy0 + r * a.sin()));
                            if i == 0 { seg.move_to(p); } else { seg.line_to(p); }
                        }
                        if let Ok(path) = seg.build() { window.paint_path(path, rgb(*c)); }
                    }
                    if !center_pct.is_empty() {
                        let mut draw = |text: &str, size_px: f32, color: u32, dy: f32| {
                            let run = TextRun {
                                len: text.len(),
                                font: font("Manrope"),
                                color: rgb(color).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let line = window.text_system().shape_line(SharedString::from(text.to_string()), px(size_px), &[run], None);
                            let tw = f32::from(line.width());
                            let _ = line.paint(point(px(cx0 - tw * 0.5), px(cy0 + dy)), px(size_px + 2.0), gpui::TextAlign::Left, None, window, cx);
                        };
                        draw(&center_pct, 18.0, t.text, -15.0);
                        draw(&center_name, 10.5, t.muted, 7.0);
                    }
                },
            )
            .size_full(),
        ))
        .child(legend)
}

fn tm_layout(weights: &[f64], x: f32, y: f32, w: f32, h: f32, out: &mut Vec<(f32, f32, f32, f32)>) {
    if weights.is_empty() || w <= 0.0 || h <= 0.0 {
        return;
    }
    if weights.len() == 1 {
        out.push((x, y, w, h));
        return;
    }
    let total: f64 = weights.iter().sum::<f64>().max(1e-9);
    let mut acc = 0.0_f64;
    let mut split = 0usize;
    for i in 0..weights.len() - 1 {
        acc += weights[i];
        split = i;
        if acc / total >= 0.5 {
            break;
        }
    }
    let first = (acc / total).clamp(0.05, 0.95) as f32;
    if w >= h * 1.15 {
        tm_layout(&weights[..=split], x, y, w * first, h, out);
        tm_layout(&weights[split + 1..], x + w * first, y, w * (1.0 - first), h, out);
    } else {
        tm_layout(&weights[..=split], x, y, w, h * first, out);
        tm_layout(&weights[split + 1..], x, y + h * first, w, h * (1.0 - first), out);
    }
}

/// 板块热力图（面积 = 权重/成交额，颜色 = 涨跌幅，红涨绿跌）。
pub fn treemap(t: Theme, items: Vec<(String, f64, f64)>, height: f32) -> Div {
    let mut sorted = items;
    sorted.retain(|(_, w, _)| *w > 0.0);
    sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    sorted.truncate(18);
    let weights: Vec<f64> = sorted.iter().map(|(_, w, _)| *w).collect();
    let up = t.up;
    let down = t.down;
    let text = t.text;
    let bg = t.surface2;
    div().w_full().h(px(height)).rounded(px(8.)).overflow_hidden().bg(rgb(bg)).child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, cx| {
                if sorted.is_empty() {
                    return;
                }
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let mut rects = Vec::with_capacity(weights.len());
                tm_layout(&weights, 0.0, 0.0, w, h, &mut rects);
                for (i, (name, _, pct)) in sorted.iter().enumerate() {
                    let Some((rx, ry, rw, rh)) = rects.get(i).copied() else { continue };
                    if rw < 2.0 || rh < 2.0 {
                        continue;
                    }
                    let base = if *pct >= 0.0 { up } else { down };
                    let intensity = ((pct.abs() / 5.0) as f32).clamp(0.0, 1.0);
                    let mut c = rgb(base);
                    c.a = 0.55 + intensity * 0.38;
                    window.paint_quad(quad(
                        gpui::Bounds { origin: point(px(ox + rx + 1.0), px(oy + ry + 1.0)), size: gpui::size(px((rw - 2.0).max(1.0)), px((rh - 2.0).max(1.0))) },
                        px(4.),
                        c,
                        px(0.),
                        transparent_black(),
                        BorderStyle::Solid,
                    ));
                    if rw > 34.0 && rh > 20.0 {
                        let label: String = name.chars().take(((rw - 10.0) / 12.0).max(1.0) as usize).collect();
                        let tx = ox + rx + 6.0;
                        paint_chart_text(window, cx, &label, tx, oy + ry + 4.0, 0xFFFFFF, 11.0);
                        if rh > 38.0 {
                            let p = format!("{:+.2}%", pct);
                            paint_chart_text(window, cx, &p, tx, oy + ry + 20.0, 0xFFFFFF, 10.0);
                        }
                    }
                }
                let _ = text;
            },
        )
        .size_full(),
    )
}

/// 资金流向：主力净流入/净流出到行业板块的桑基流向图。
/// 只使用真实板块主力净额；输入为 (板块名, 正数金额)。
pub fn capital_flow_sankey(t: Theme, inflows: Vec<(String, f64)>, outflows: Vec<(String, f64)>, height: f32) -> Div {
    let up = t.up;
    let down = t.down;
    let text = t.text;
    let muted = t.muted;
    let surface3 = t.surface3;
    let track = t.surface2;
    let mut ins = inflows;
    let mut outs = outflows;
    ins.retain(|(_, v)| *v > 0.0);
    outs.retain(|(_, v)| *v > 0.0);
    ins.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    outs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ins.truncate(4);
    outs.truncate(3);
    let total_in: f64 = ins.iter().map(|(_, v)| *v).sum();
    let total_out: f64 = outs.iter().map(|(_, v)| *v).sum();
    let fmt_amt = move |v: f64| -> String {
        if v >= 1e8 { format!("{:.1}亿", v / 1e8) } else if v >= 1e4 { format!("{:.0}万", v / 1e4) } else { format!("{:.0}", v) }
    };
    let data_in = ins.clone();
    let data_out = outs.clone();
    div().w_full().h(px(height)).child(
        canvas(
            move |_, _, _| {},
            move |bounds, _, window, cx| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w < 80.0 || h < 80.0 { return; }
                let has_in = !data_in.is_empty();
                let has_out = !data_out.is_empty();
                let (in_top, in_bot, out_top, out_bot) = match (has_in, has_out) {
                    (true, true) => (oy + 16.0, oy + h * 0.46, oy + h * 0.54, oy + h - 14.0),
                    (true, false) => (oy + 16.0, oy + h - 14.0, 0.0, 0.0),
                    (false, true) => (0.0, 0.0, oy + 16.0, oy + h - 14.0),
                    _ => (0.0, 0.0, 0.0, 0.0),
                };
                let source_x = ox + 78.0;
                let target_x = (ox + w - 118.0).max(source_x + 40.0);
                let node_w = 7.0;
                let gap = 5.0_f32;

                let mut draw_group = |items: &[(String, f64)], total: f64, top: f32, bottom: f32, is_in: bool| {
                    if items.is_empty() || bottom <= top { return; }
                    let color = if is_in { up } else { down };
                    let avail = bottom - top;
                    let n = items.len() as f32;
                    let usable = (avail - gap * (n - 1.0)).max(8.0);
                    let mut cy = top;
                    let source_mid = (top + bottom) * 0.5;
                    for (idx, (name, amount)) in items.iter().enumerate() {
                        let ih = (usable * (*amount / total.max(1e-9)) as f32).max(7.0);
                        let target_mid = cy + ih * 0.5;
                        // 流向带：从主力来源节点到行业节点
                        let mut ribbon = PathBuilder::stroke(px(ih.max(5.0) * 0.72));
                        let steps = 18usize;
                        for s in 0..=steps {
                            let tt = s as f32 / steps as f32;
                            let e = tt * tt * (3.0 - 2.0 * tt);
                            let bx = source_x + (target_x - source_x) * tt;
                            let by = source_mid + (target_mid - source_mid) * e;
                            if s == 0 { ribbon.move_to(point(px(bx), px(by))); } else { ribbon.line_to(point(px(bx), px(by))); }
                        }
                        if let Ok(path) = ribbon.build() {
                            let mut c = rgb(color);
                            c.a = 0.20;
                            window.paint_path(path, c);
                        }
                        // 行业节点
                        window.paint_quad(quad(
                            gpui::Bounds { origin: point(px(target_x), px(cy)), size: gpui::size(px(node_w), px(ih)) },
                            px(2.5), rgb(color), px(0.), transparent_black(), BorderStyle::Solid,
                        ));
                        let label: String = name.chars().take(5).collect();
                        paint_chart_text(window, cx, &label, target_x + node_w + 8.0, cy - 2.0, text, 10.5);
                        let amt = format!("{}{}", if is_in { "+" } else { "-" }, fmt_amt(*amount));
                        paint_chart_text(window, cx, &amt, target_x + node_w + 8.0, cy + 11.0, color, 9.5);
                        cy += ih + gap;
                        let _ = idx;
                    }
                    // 来源节点与标签
                    window.paint_quad(quad(
                        gpui::Bounds { origin: point(px(source_x), px(top)), size: gpui::size(px(node_w), px((bottom - top).max(4.0))) },
                        px(3.0), rgb(color), px(0.), transparent_black(), BorderStyle::Solid,
                    ));
                    let title = if is_in { "主力流入" } else { "主力流出" };
                    paint_chart_text(window, cx, title, ox + 4.0, source_mid - 14.0, muted, 10.5);
                    let amount = format!("{}{}", if is_in { "+" } else { "-" }, fmt_amt(total));
                    paint_chart_text(window, cx, &amount, ox + 4.0, source_mid - 1.0, color, 11.5);
                };
                draw_group(&data_in, total_in, in_top, in_bot, true);
                draw_group(&data_out, total_out, out_top, out_bot, false);
                if !has_in && !has_out {
                    paint_chart_text(window, cx, "暂无行业资金流向数据", ox + 20.0, oy + h * 0.45, muted, 11.0);
                }
                let _ = (track, surface3);
            },
        )
        .size_full(),
    )
}
