//! 多智能体：7 位 A 股分析师 → 质量门禁 → 多空辩论 → 研究经理 → 交易员 → 三方风控 → 组合经理；真实决策绩效。

use crate::dsh_team::{default_team_model_not_ready_message, TeamRoleProgress, TeamRoleStatus};
use crate::state::{Page, VernierApp};
use crate::widgets::*;
use gpui::prelude::*;
use crate::icons::{icon, Icon};
use gpui::{div, px, rgb, Animation, AnimationExt, ClickEvent, Context, Div, FontWeight};
use std::time::Duration;

fn workflow_strip(t: crate::theme::Theme, running: bool) -> Div {
    let steps: [(&str, Icon); 6] = [
        ("分析师", Icon::Users),
        ("多空辩论", Icon::Zap),
        ("研究经理", Icon::Telescope),
        ("交易员", Icon::Activity),
        ("三方风控", Icon::AlertTriangle),
        ("组合经理", Icon::Wallet),
    ];
    let mut row = div().flex().flex_row().items_center().justify_center().flex_wrap().w_full();
    for (i, (label, ic)) in steps.iter().enumerate() {
        let node = div().flex().flex_col().items_center().gap(px(4.)).w(px(86.))
            .child(
                div().flex().items_center().justify_center().w(px(34.)).h(px(34.)).rounded(px(99.))
                    .bg(if running { rgb(t.accent_soft) } else { rgb(t.surface2) })
                    .border_1().border_color(rgb(if running { t.accent } else { t.border_soft }))
                    .child(icon(t, *ic, 16.0, if running { t.accent_text } else { t.muted })),
            )
            .child(div().text_size(px(10.5)).font_weight(FontWeight::MEDIUM).text_color(rgb(if running { t.text } else { t.muted })).child(*label))
            .child(div().font_family("JetBrains Mono").text_size(px(9.)).text_color(rgb(t.faint)).child(format!("STEP {}", i + 1)));
        let node = if running {
            node.with_animation(("agent-step", i), Animation::new(Duration::from_millis(950)).repeat().with_easing(|x| if x < 0.5 { x * 2.0 } else { (1.0 - x) * 2.0 }), |el, d| el.opacity(0.55 + 0.45 * d)).into_any_element()
        } else {
            node.into_any_element()
        };
        row = row.child(node);
        if i + 1 < steps.len() {
            row = row.child(div().w(px(18.)).h(px(1.)).bg(rgb(if running { t.accent } else { t.border })).mt(px(-16.)));
        }
    }
    row
}

fn stance_counts(a: &vernier_core::domain::AgentAnalysis) -> (usize, usize, usize) {
    let mut bull = 0;
    let mut bear = 0;
    let mut neutral = 0;
    for ar in &a.analysts {
        match ar.stance {
            vernier_core::domain::Stance::Bullish => bull += 1,
            vernier_core::domain::Stance::Bearish => bear += 1,
            _ => neutral += 1,
        }
    }
    (bull, bear, neutral)
}

fn analysis_mode_brand(a: &vernier_core::domain::AgentAnalysis) -> &'static str {
    // 团队模式由 agent_team 固定写入 `DSH 团队协作`；其余均为内置多智能体/规则引擎结果。
    if a.mode.contains("DSH 团队") {
        "DSH"
    } else {
        "内置"
    }
}

fn status_dot_sm(color: u32) -> Div {
    div()
        .w(px(6.))
        .h(px(6.))
        .rounded(px(99.))
        .bg(rgb(color))
        .flex_none()
}

fn ro_meta_badge(t: crate::theme::Theme, text: impl Into<String>) -> Div {
    div()
        .flex()
        .items_center()
        .px(px(7.))
        .py(px(2.5))
        .rounded(px(5.))
        .bg(rgb(t.surface2))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(t.muted))
        .whitespace_nowrap()
        .flex_none()
        .child(text.into())
}

fn ro_mono_meta(t: crate::theme::Theme, text: impl Into<String>) -> Div {
    div()
        .flex()
        .items_center()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(rgb(t.surface2))
        .font_family("JetBrains Mono")
        .text_size(px(10.5))
        .text_color(rgb(t.muted))
        .whitespace_nowrap()
        .flex_none()
        .child(text.into())
}

fn stance_badge(t: crate::theme::Theme, stance: vernier_core::domain::Stance, failed: bool) -> Div {
    let (label, color, bg) = if failed {
        ("失败", t.warn, t.surface2)
    } else {
        match stance {
            vernier_core::domain::Stance::Bullish => ("偏多", t.up, t.up_soft),
            vernier_core::domain::Stance::Bearish => ("偏空", t.down, t.down_soft),
            _ => ("中性", t.muted, t.surface2),
        }
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(7.))
        .py(px(2.5))
        .rounded(px(5.))
        .bg(rgb(bg))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .whitespace_nowrap()
        .flex_none()
        .child(status_dot_sm(color))
        .child(label)
}

fn quality_badge(t: crate::theme::Theme, grade: &str) -> Div {
    let color = t.risk_color(grade);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(7.))
        .py(px(2.5))
        .rounded(px(5.))
        .bg(rgb(t.surface2))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(t.muted))
        .whitespace_nowrap()
        .flex_none()
        .child(status_dot_sm(color))
        .child(format!("质量 {grade}"))
}

fn parse_rating_parts(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some((cn, rest)) = trimmed.split_once('(') {
        let en = rest.trim_end_matches(')').trim();
        let cn = cn.trim();
        if !cn.is_empty() && !en.is_empty() {
            return (cn.to_string(), Some(en.to_string()));
        }
    }
    if let Some((cn, rest)) = trimmed.split_once('（') {
        let en = rest.trim_end_matches('）').trim();
        let cn = cn.trim();
        if !cn.is_empty() && !en.is_empty() {
            return (cn.to_string(), Some(en.to_string()));
        }
    }
    (trimmed.to_string(), None)
}

fn rating_semantic_color(t: crate::theme::Theme, rating: &str) -> u32 {
    let lower = rating.to_lowercase();
    if rating.contains("买入")
        || rating.contains("增持")
        || rating.contains("看多")
        || rating.contains("强烈")
        || lower.contains("buy")
        || lower.contains("overweight")
        || lower.contains("bull")
    {
        t.up
    } else if rating.contains("卖出")
        || rating.contains("减持")
        || rating.contains("回避")
        || rating.contains("看空")
        || lower.contains("sell")
        || lower.contains("underweight")
        || lower.contains("bear")
    {
        t.down
    } else {
        t.accent
    }
}

fn strip_attribution(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    for (open, close) in [('（', '）'), ('(', ')')] {
        if trimmed.ends_with(close) {
            if let Some(pos) = trimmed.rfind(open) {
                let inside = trimmed[pos + open.len_utf8()..trimmed.len() - close.len_utf8()].trim();
                let before = trimmed[..pos].trim();
                if !before.is_empty()
                    && (inside.contains("DSH")
                        || inside.contains("经理")
                        || inside.contains("组合")
                        || inside.contains("主控"))
                {
                    return (before.to_string(), Some(inside.to_string()));
                }
            }
        }
    }
    (trimmed.to_string(), None)
}

fn normalize_for_dedup(raw: &str) -> String {
    let (without_attr, _) = strip_attribution(raw);
    let body = if let Some((_, rest)) = without_attr.split_once('｜') {
        rest
    } else if let Some((_, rest)) = without_attr.split_once('|') {
        rest
    } else {
        &without_attr
    };
    body.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '*' | '`' | '#' | '｜' | '|' | '：' | ':' | '，' | ',' | '。' | '；' | ';' | '（' | '）' | '(' | ')' | '、'
                )
        })
        .collect::<String>()
        .to_lowercase()
}

fn is_duplicate_summary(summary: &str, llm_note: &str) -> bool {
    let s = normalize_for_dedup(summary);
    let n = normalize_for_dedup(llm_note);
    if s.is_empty() || n.is_empty() {
        return true;
    }
    s == n || n.contains(&s) || s.contains(&n)
}

fn split_evidence_source(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim();
    // 形如：[资金流] 2026-12-31...
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((src, body)) = rest.split_once(']') {
            let src = src.trim();
            let body = body.trim();
            if !src.is_empty() && !body.is_empty() {
                return (Some(src.to_string()), body.to_string());
            }
        }
    }
    // 形如：行情：最新214.77元... 或 盘口: 买一...
    for sep in ['：', ':'] {
        if let Some((src, body)) = trimmed.split_once(sep) {
            let src = src.trim();
            let body = body.trim();
            if !src.is_empty() && src.chars().count() <= 14 && !body.is_empty() && !src.contains("http") {
                return (Some(src.to_string()), body.to_string());
            }
        }
    }
    // 形如：财务F10 2026-09-30...
    if let Some((head, tail)) = trimmed.split_once(' ') {
        let head = head.trim();
        let tail = tail.trim();
        if !head.is_empty()
            && head.chars().count() <= 10
            && !tail.is_empty()
            && (head.contains("F10")
                || head.contains("行情")
                || head.contains("技术")
                || head.contains("资金")
                || head.contains("研报")
                || head.contains("公告")
                || head.contains("新闻")
                || head.contains("筹码")
                || head.contains("盘口"))
        {
            return (Some(head.to_string()), tail.to_string());
        }
    }
    (None, trimmed.to_string())
}

fn extract_missing_details(report: &vernier_core::domain::AnalystReport) -> Vec<String> {
    let keywords = ["数据缺失", "缺口", "无法量化", "未披露", "暂无", "仅见", "未获取"];
    let mut out = Vec::new();
    for line in report.points.iter().chain(report.evidence.iter()) {
        let cleaned = crate::markdown::strip_list_prefix(line).trim();
        if keywords.iter().any(|kw| cleaned.contains(kw)) && !out.iter().any(|x| x == cleaned) {
            out.push(cleaned.to_string());
        }
    }
    out
}

fn matching_trace_steps<'a>(
    a: &'a vernier_core::domain::AgentAnalysis,
    report: &vernier_core::domain::AnalystReport,
) -> Vec<&'a vernier_core::domain::AgentTraceStep> {
    a.trace
        .iter()
        .filter(|step| {
            (!report.role.trim().is_empty()
                && (step.stage.contains(&report.role) || step.detail.contains(&report.role)))
                || (!report.title.trim().is_empty()
                    && (step.stage.contains(&report.title) || step.detail.contains(&report.title)))
        })
        .collect()
}

fn compact_metric_col(
    t: crate::theme::Theme,
    label: &str,
    content: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .min_w(px(88.))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(t.faint))
                .whitespace_nowrap()
                .child(label.to_string()),
        )
        .child(content)
}

fn v_sep(t: crate::theme::Theme) -> Div {
    div()
        .w(px(1.))
        .h(px(30.))
        .bg(rgb(t.border_soft))
        .flex_none()
}

fn analyst_overview_card(
    t: crate::theme::Theme,
    idx: usize,
    ar: &vernier_core::domain::AnalystReport,
    cx: &mut Context<VernierApp>,
) -> gpui::Stateful<Div> {
    let failed = ar.quality == "F";
    let parsed_summary = crate::markdown::parse_inline(&ar.summary);
    let (summary_preview, _) = parsed_summary.truncated(96);

    let mut bullets = div().flex().flex_col().gap(px(5.)).w_full().min_w(px(0.));
    for p in ar.points.iter().take(3) {
        let stripped = crate::markdown::strip_list_prefix(p);
        let parsed = crate::markdown::parse_inline(stripped);
        let (preview, _) = parsed.truncated(66);
        bullets = bullets.child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(6.))
                .w_full()
                .min_w(px(0.))
                .child(
                    div()
                        .mt(px(7.))
                        .w(px(4.))
                        .h(px(4.))
                        .rounded(px(99.))
                        .bg(rgb(t.faint))
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(crate::markdown::render_parsed_inline(t, &preview, 11.5, t.text)),
                ),
        );
    }
    let more_count = ar.points.len().saturating_sub(3);

    div()
        .id(eid(format!("ag-analyst-card-{idx}")))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(10.))
        .flex_1()
        .min_w(px(0.))
        .p(px(14.))
        .rounded(px(10.))
        .bg(rgb(t.surface))
        .border_1()
        .border_color(rgb(if failed { t.warn } else { t.border }))
        .cursor_pointer()
        .hover(move |s| s.border_color(rgb(t.accent)).bg(rgb(t.surface2)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.agents.selected_analyst = Some(idx);
            cx.notify();
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(9.))
                .w_full()
                .min_w(px(0.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .w_full()
                        .min_w(px(0.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(t.text))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(ar.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .flex_none()
                                .child(stance_badge(t, ar.stance, failed))
                                .child(quality_badge(t, &ar.quality)),
                        ),
                )
                .child(crate::markdown::render_parsed_inline(
                    t,
                    &summary_preview,
                    11.5,
                    if failed { t.warn } else { t.muted },
                ))
                .when(!ar.points.is_empty(), |d| d.child(bullets))
                .when(more_count > 0, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(t.faint))
                            .child(format!("+{more_count} 条更多要点")),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .w_full()
                .pt(px(9.))
                .border_t_1()
                .border_color(rgb(t.border_soft))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(t.faint))
                                .whitespace_nowrap()
                                .child(format!("证据 {} 项", ar.evidence.len())),
                        )
                        .when(ar.missing_data > 0, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .whitespace_nowrap()
                                    .child(status_dot_sm(t.warn))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(t.warn))
                                            .child(format!("缺口 {} 项", ar.missing_data)),
                                    ),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(t.accent_text))
                        .whitespace_nowrap()
                        .flex_none()
                        .child("查看详情 →"),
                ),
        )
}

/// 专属「分析师详细结论」子页面（全宽双栏阅读体验）。
fn analyst_detail_view(
    t: crate::theme::Theme,
    a: &vernier_core::domain::AgentAnalysis,
    idx: usize,
    cx: &mut Context<VernierApp>,
) -> Div {
    let report = &a.analysts[idx];
    let failed = report.quality == "F";
    let total = a.analysts.len();
    let has_prev = idx > 0;
    let has_next = idx + 1 < total;
    let missing_details = extract_missing_details(report);
    let traces = matching_trace_steps(a, report);

    // 顶部返回与翻页导航栏
    let nav_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .min_w(px(0.))
                .child(
                    btn(t, "ag-detail-back", "← 返回结论总览", false, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.agents.selected_analyst = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    btn(t, "ag-detail-home", "返回主页", false, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.agents.selected_analyst = None;
                            this.agents.view = crate::state::SubPageView::Home;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(t.muted))
                                .whitespace_nowrap()
                                .child(format!("{} {}", a.symbol, a.name)),
                        )
                        .child(div().text_size(px(12.)).text_color(rgb(t.faint)).child("/"))
                        .child(
                            div()
                                .min_w(px(0.))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(t.text))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(report.title.clone()),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .flex_none()
                .child(
                    btn(t, "ag-detail-prev", "← 上一位", false, !has_prev).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if idx > 0 {
                                this.agents.selected_analyst = Some(idx - 1);
                                cx.notify();
                            }
                        },
                    )),
                )
                .child(ro_meta_badge(t, format!("{} / {}", idx + 1, total)))
                .child(
                    btn(t, "ag-detail-next", "下一位 →", false, !has_next).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if idx + 1 < total {
                                this.agents.selected_analyst = Some(idx + 1);
                                cx.notify();
                            }
                        },
                    )),
                ),
        );

    // 快速切换栏
    let mut quick_strip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .flex_wrap()
        .w_full();
    for (i, ar) in a.analysts.iter().enumerate() {
        let active = i == idx;
        let dot_color = if ar.quality == "F" {
            t.warn
        } else {
            match ar.stance {
                vernier_core::domain::Stance::Bullish => t.up,
                vernier_core::domain::Stance::Bearish => t.down,
                _ => t.muted,
            }
        };
        quick_strip = quick_strip.child(
            div()
                .id(eid(format!("ag-detail-tab-{i}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(7.))
                .bg(rgb(if active { t.accent_soft } else { t.surface }))
                .border_1()
                .border_color(rgb(if active { t.accent } else { t.border_soft }))
                .cursor_pointer()
                .hover(move |s| s.border_color(rgb(t.accent)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.agents.selected_analyst = Some(i);
                    cx.notify();
                }))
                .child(status_dot_sm(dot_color))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                        .text_color(rgb(if active { t.accent_text } else { t.text }))
                        .whitespace_nowrap()
                        .child(ar.title.clone()),
                ),
        );
    }

    // 左侧主阅读区 (~68%)
    let mut callout_bg = rgb(t.accent);
    callout_bg.a = if t.is_dark() { 0.10 } else { 0.04 };
    let mut points_col = div().flex().flex_col().gap(px(12.)).w_full().min_w(px(0.));
    if report.points.is_empty() {
        points_col = points_col.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(t.faint))
                .child("该角色未返回分条要点。"),
        );
    } else {
        for p in &report.points {
            let clean = crate::markdown::strip_list_prefix(p);
            points_col = points_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(10.))
                    .w_full()
                    .min_w(px(0.))
                    .pb(px(10.))
                    .border_b_1()
                    .border_color(rgb(t.border_soft))
                    .child(
                        div()
                            .mt(px(8.))
                            .w(px(5.))
                            .h(px(5.))
                            .rounded(px(99.))
                            .bg(rgb(t.accent))
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(crate::markdown::render_markdown(t, clean, 12.5)),
                    ),
            );
        }
    }

    let main_card = card(t)
        .flex_1()
        .min_w(px(0.))
        .p(px(20.))
        .gap(px(16.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .flex_wrap()
                .w_full()
                .pb(px(12.))
                .border_b_1()
                .border_color(rgb(t.border_soft))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(t.text))
                                .child(report.title.clone()),
                        )
                        .when(!report.role.trim().is_empty(), |d| {
                            d.child(ro_mono_meta(t, report.role.clone()))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flex_none()
                        .child(stance_badge(t, report.stance, failed))
                        .child(quality_badge(t, &report.quality)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .w_full()
                .min_w(px(0.))
                .rounded(px(8.))
                .bg(callout_bg)
                .overflow_hidden()
                .child(div().w(px(3.5)).flex_none().bg(rgb(if failed { t.warn } else { t.accent })))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .flex_1()
                        .min_w(px(0.))
                        .p(px(14.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(if failed { t.warn } else { t.accent_text }))
                                .child("核心结论"),
                        )
                        .child(crate::markdown::render_markdown(t, &report.summary, 13.0)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .w_full()
                .min_w(px(0.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(t.text))
                                .child("完整分析要点"),
                        )
                        .child(ro_meta_badge(t, format!("{} 条", report.points.len()))),
                )
                .child(points_col),
        );

    // 右侧证据与诊断栏 (~32%)
    let mut ev_col = div().flex().flex_col().gap(px(8.)).w_full().min_w(px(0.));
    if report.evidence.is_empty() {
        ev_col = ev_col.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(t.faint))
                .child("暂无引用证据记录"),
        );
    } else {
        for ev in &report.evidence {
            let (src, body) = split_evidence_source(ev);
            ev_col = ev_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .w_full()
                    .min_w(px(0.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(rgb(t.surface2))
                    .border_1()
                    .border_color(rgb(t.border_soft))
                    .when_some(src, |d, s| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.5))
                                        .rounded(px(4.))
                                        .bg(rgb(if t.is_dark() { t.surface3 } else { t.surface }))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(t.muted))
                                        .child(s),
                                ),
                        )
                    })
                    .child(crate::markdown::render_inline(t, &body, 11.5, t.text)),
            );
        }
    }

    let mut gap_col = div().flex().flex_col().gap(px(6.)).w_full().min_w(px(0.));
    if report.missing_data == 0 && missing_details.is_empty() {
        gap_col = gap_col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(status_dot_sm(t.good))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(t.muted))
                        .child("未发现显式数据缺口"),
                ),
        );
    } else if missing_details.is_empty() {
        gap_col = gap_col.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(t.muted))
                .child(format!("该角色标记了 {} 处数据缺口。", report.missing_data)),
        );
    } else {
        for g in &missing_details {
            gap_col = gap_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(7.))
                    .w_full()
                    .min_w(px(0.))
                    .child(
                        div()
                            .mt(px(7.))
                            .w(px(4.5))
                            .h(px(4.5))
                            .rounded(px(99.))
                            .bg(rgb(t.warn))
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(crate::markdown::render_inline(t, g, 11.5, t.text)),
                    ),
            );
        }
    }

    let mut right_rail = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .w(px(360.))
        .flex_none()
        .child(
            card(t)
                .child(
                    section_header(t, "数据支撑与证据", None)
                        .child(ro_meta_badge(t, format!("{} 项", report.evidence.len()))),
                )
                .child(ev_col),
        )
        .child(
            card(t)
                .child(
                    section_header(t, "数据缺口与限制", None).child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .bg(rgb(t.surface2))
                            .text_size(px(10.5))
                            .text_color(rgb(if report.missing_data > 0 { t.warn } else { t.muted }))
                            .child(format!("{} 处", report.missing_data)),
                    ),
                )
                .child(gap_col),
        );

    if !traces.is_empty() {
        let mut tr_col = div().flex().flex_col().gap(px(6.)).w_full().min_w(px(0.));
        for step in traces.iter().take(12) {
            let s_color = match step.status.as_str() {
                "ok" => t.good,
                "missing" | "fallback" => t.warn,
                _ => t.muted,
            };
            tr_col = tr_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .w_full()
                    .min_w(px(0.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(rgb(t.surface2))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(rgb(t.text))
                                    .child(step.tool.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(status_dot_sm(s_color))
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(rgb(s_color))
                                            .child(step.status.clone()),
                                    ),
                            ),
                    )
                    .when(!step.detail.trim().is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(t.muted))
                                .child(step.detail.clone()),
                        )
                    }),
            );
        }
        right_rail = right_rail.child(
            card(t)
                .child(
                    section_header(t, "协作轨迹", None)
                        .child(ro_meta_badge(t, format!("{} 步", traces.len()))),
                )
                .child(tr_col),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .w_full()
        .min_w(px(0.))
        .child(nav_bar)
        .child(quick_strip)
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(14.))
                .w_full()
                .min_w(px(0.))
                .child(main_card)
                .child(right_rail),
        )
}

fn analysis_sections(
    t: crate::theme::Theme,
    a: &vernier_core::domain::AgentAnalysis,
    elapsed_ms: Option<u64>,
    role_total: usize,
    cx: &mut Context<VernierApp>,
) -> Div {
    let mut root = div().flex().flex_col().gap(px(14.)).w_full().min_w(px(0.));
    let brand = analysis_mode_brand(a);
    let grade_color = t.risk_color(&a.quality_grade);
    let total = role_total.max(a.analysts.len()).max(a.llm_roles_ok).max(1);
    let (bull, bear, neutral) = stance_counts(a);
    let vote_total = bull + bear + neutral;
    let vote_denom = vote_total.max(1) as f32;
    let consensus = if vote_total == 0 {
        "--".to_string()
    } else if bull >= bear && bull >= neutral {
        format!("偏多 ({bull}/{vote_total})")
    } else if bear >= bull && bear >= neutral {
        format!("偏空 ({bear}/{vote_total})")
    } else {
        format!("中性 ({neutral}/{vote_total})")
    };
    let conf_score = match a.final_decision.confidence.as_str() {
        "高" => 88,
        "中" => 62,
        "低" => 35,
        _ => 50,
    };
    let (rating_cn, rating_en) = parse_rating_parts(&a.final_decision.rating);
    let rating_color = rating_semantic_color(t, &a.final_decision.rating);
    let (summary_clean, summary_attr) = strip_attribution(&a.final_decision.summary);
    let show_extra_llm_note = a
        .llm_note
        .as_deref()
        .map(|n| !n.trim().is_empty() && !is_duplicate_summary(&a.final_decision.summary, n))
        .unwrap_or(false);

    // ------------------------------------------------------------------ 1. 精简报告顶栏
    let report_header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .flex_wrap()
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .min_w(px(0.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(t.text))
                        .whitespace_nowrap()
                        .child(format!("{} {}", a.symbol, a.name)),
                )
                .child(ro_meta_badge(t, "多智能体投研结论")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(t.faint))
                        .child(format!("{} · {}", a.mode, a.generated_at)),
                )
                .child(quality_badge(t, &a.quality_grade)),
        );

    // ------------------------------------------------------------------ 2. 决策摘要 Hero 条
    let hero_left = div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(6.))
        .w(px(236.))
        .flex_none()
        .pr(px(16.))
        .border_r_1()
        .border_color(rgb(t.border_soft))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(t.muted))
                .child("最终评级"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(26.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(rating_color))
                        .child(rating_cn),
                )
                .when_some(rating_en, |d, en| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(t.faint))
                            .child(en),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .flex_wrap()
                .text_size(px(11.5))
                .text_color(rgb(t.muted))
                .child(format!("置信度 {} · {}", a.final_decision.confidence, conf_score))
                .child(div().text_color(rgb(t.faint)).child("·"))
                .child(format!("共识 {consensus}")),
        );

    let mini_vote_bar = div()
        .flex()
        .flex_row()
        .w(px(96.))
        .h(px(4.))
        .rounded(px(99.))
        .overflow_hidden()
        .bg(rgb(t.surface3))
        .when(bull > 0, |d| d.child(div().h_full().w(gpui::relative(bull as f32 / vote_denom)).bg(rgb(t.up))))
        .when(neutral > 0, |d| d.child(div().h_full().w(gpui::relative(neutral as f32 / vote_denom)).bg(rgb(t.muted))))
        .when(bear > 0, |d| d.child(div().h_full().w(gpui::relative(bear as f32 / vote_denom)).bg(rgb(t.down))));

    let metrics_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .flex_wrap()
        .w_full()
        .child(compact_metric_col(
            t,
            "投票分布",
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.text))
                        .whitespace_nowrap()
                        .child(format!("多 {bull} / 中 {neutral} / 空 {bear}")),
                )
                .child(mini_vote_bar),
        ))
        .child(v_sep(t))
        .child(compact_metric_col(
            t,
            &format!("{brand} 角色"),
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(t.text))
                .whitespace_nowrap()
                .child(format!("{}/{}", a.llm_roles_ok, total)),
        ))
        .child(v_sep(t))
        .child(compact_metric_col(
            t,
            "数据质量",
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(status_dot_sm(grade_color))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.text))
                        .whitespace_nowrap()
                        .child(format!("{} 级", a.quality_grade)),
                ),
        ))
        .child(v_sep(t))
        .child(compact_metric_col(
            t,
            if elapsed_ms.is_some() { "耗时" } else { "归档战绩" },
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(status_dot_sm(t.good))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.text))
                        .whitespace_nowrap()
                        .child(
                            elapsed_ms
                                .map(|ms| format!("{:.1}s", ms as f64 / 1000.0))
                                .unwrap_or_else(|| "已记录".into()),
                        ),
                ),
        ));

    let hero_right = div()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(12.))
        .flex_1()
        .min_w(px(0.))
        .pl(px(16.))
        .child(metrics_row)
        .when(!a.final_decision.horizon.trim().is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.))
                    .w_full()
                    .min_w(px(0.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(rgb(t.border_soft))
                    .child(ro_meta_badge(t, "节奏建议"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(crate::markdown::render_inline(
                                t,
                                &a.final_decision.horizon,
                                12.5,
                                t.text,
                            )),
                    ),
            )
        });

    let hero_strip = div()
        .flex()
        .flex_row()
        .items_stretch()
        .w_full()
        .min_w(px(0.))
        .p(px(16.))
        .rounded(px(10.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft))
        .child(hero_left)
        .child(hero_right);

    // ------------------------------------------------------------------ 3. 核心结论 + 综合依据（去重 + Markdown）
    let mut callout_bg = rgb(t.accent);
    callout_bg.a = if t.is_dark() { 0.10 } else { 0.04 };
    let core_callout = div()
        .flex()
        .flex_row()
        .w_full()
        .min_w(px(0.))
        .rounded(px(8.))
        .bg(callout_bg)
        .overflow_hidden()
        .child(div().w(px(3.5)).flex_none().bg(rgb(t.accent)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .flex_1()
                .min_w(px(0.))
                .px(px(14.))
                .py(px(11.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(t.accent_text))
                                .child("核心结论"),
                        )
                        .when_some(summary_attr, |d, attr| {
                            d.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(t.faint))
                                    .child(attr),
                            )
                        }),
                )
                .child(crate::markdown::render_markdown(t, &summary_clean, 13.0)),
        );

    let extra_note_el = if show_extra_llm_note {
        a.llm_note.as_deref().map(|n| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .w_full()
                .min_w(px(0.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(rgb(t.surface2))
                .border_1()
                .border_color(rgb(t.border_soft))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.muted))
                        .child("综合裁决补充"),
                )
                .child(crate::markdown::render_markdown(t, n, 12.0))
        })
    } else {
        None
    };

    let thesis_block = (!a.final_decision.thesis.trim().is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .w_full()
            .min_w(px(0.))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(t.muted))
                    .child("综合分析依据"),
            )
            .child(crate::markdown::render_markdown(
                t,
                &a.final_decision.thesis,
                12.5,
            ))
    });

    // ------------------------------------------------------------------ 4. 双栏操作与风险矩阵
    let build_matrix_col = |title: &str, dot_color: u32, items: &[String]| -> Div {
        let mut list = div().flex().flex_col().gap(px(8.)).w_full().min_w(px(0.));
        if items.is_empty() {
            list = list.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(t.faint))
                    .child("暂无记录"),
            );
        } else {
            for item in items {
                let clean = crate::markdown::strip_list_prefix(item);
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .w_full()
                        .min_w(px(0.))
                        .child(
                            div()
                                .mt(px(7.))
                                .w(px(4.5))
                                .h(px(4.5))
                                .rounded(px(99.))
                                .bg(rgb(dot_color))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(crate::markdown::render_inline(t, clean, 12.0, t.text)),
                        ),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_w(px(0.))
            .p(px(14.))
            .rounded(px(9.))
            .bg(rgb(t.surface))
            .border_1()
            .border_color(rgb(t.border_soft))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.))
                    .child(status_dot_sm(dot_color))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.text))
                            .child(title.to_string()),
                    ),
            )
            .child(list)
    };

    let matrix = (!a.final_decision.strategic_actions.is_empty()
        || !a.final_decision.risk_alerts.is_empty())
    .then(|| {
        div()
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(12.))
            .w_full()
            .min_w(px(0.))
            .child(build_matrix_col(
                "操作与观察条件",
                t.accent,
                &a.final_decision.strategic_actions,
            ))
            .child(build_matrix_col(
                "核心风险与数据缺口",
                t.warn,
                &a.final_decision.risk_alerts,
            ))
    });

    let head = card(t)
        .p(px(18.))
        .gap(px(14.))
        .child(report_header)
        .child(hero_strip)
        .child(core_callout)
        .when_some(extra_note_el, |d, el| d.child(el))
        .when_some(thesis_block, |d, el| d.child(el))
        .when_some(matrix, |d, el| d.child(el));
    root = root.child(head);

    // ------------------------------------------------------------------ 分析师观点：舒展 3 列可点击卡片网格
    let mut analysts_body = div().flex().flex_col().gap(px(12.)).w_full().min_w(px(0.));
    if a.analysts.is_empty() {
        analysts_body = analysts_body.child(empty_state(
            t,
            "没有可显示的角色报告（可能全部角色失败，详见质量与记录）",
        ));
    } else {
        for chunk_start in (0..a.analysts.len()).step_by(3) {
            let chunk_end = (chunk_start + 3).min(a.analysts.len());
            let mut row = div()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(12.))
                .w_full()
                .min_w(px(0.));
            for idx in chunk_start..chunk_end {
                row = row.child(analyst_overview_card(t, idx, &a.analysts[idx], cx));
            }
            for _ in chunk_end..(chunk_start + 3) {
                row = row.child(div().flex_1().min_w(px(0.)));
            }
            analysts_body = analysts_body.child(row);
        }
    }
    root = root.child(
        card(t)
            .p(px(18.))
            .gap(px(12.))
            .child(
                section_header(t, "分析师观点", Some("点击任意卡片查看完整分析结论、证据与缺口"))
                    .child(ro_meta_badge(t, format!("{} 位", a.analysts.len()))),
            )
            .child(analysts_body),
    );

    // ------------------------------------------------------------------ 多空辩论 / 三方风控（Markdown 渲染）
    let mut debate = div().flex().flex_col().gap(px(10.)).w_full().min_w(px(0.));
    for d in &a.debate {
        let c = match d.stance {
            vernier_core::domain::Stance::Bullish => t.up,
            vernier_core::domain::Stance::Bearish => t.down,
            _ => t.muted,
        };
        debate = debate.child(
            div()
                .flex()
                .flex_row()
                .gap(px(9.))
                .items_start()
                .w_full()
                .min_w(px(0.))
                .child(tag(t, format!("R{} · {}", d.round, d.speaker), c))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(crate::markdown::render_markdown(t, &d.content, 12.0)),
                ),
        );
    }
    let mut risk = div().flex().flex_col().gap(px(10.)).w_full().min_w(px(0.));
    for d in &a.risk_debate {
        let c = match d.stance {
            vernier_core::domain::Stance::Bullish => t.up,
            vernier_core::domain::Stance::Bearish => t.down,
            _ => t.muted,
        };
        risk = risk.child(
            div()
                .flex()
                .flex_row()
                .gap(px(9.))
                .items_start()
                .w_full()
                .min_w(px(0.))
                .child(tag(t, &d.speaker, c))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(crate::markdown::render_markdown(t, &d.content, 12.0)),
                ),
        );
    }
    root = root.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(14.))
            .items_start()
            .w_full()
            .child(card(t).flex_1().min_w(px(380.)).child(section_header(t, "多空辩论", None)).child(debate))
            .child(card(t).flex_1().min_w(px(380.)).child(section_header(t, "三方风控", None)).child(risk)),
    );

    let ver = |title: &str, v: &Option<vernier_core::domain::Verdict>| -> Div {
        let mut c = card(t).flex_1().min_w(px(340.)).child(section_header(t, title, None));
        if let Some(v) = v {
            c = c
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(ro_meta_badge(t, v.rating.clone()))
                        .child(ro_meta_badge(t, v.confidence.clone())),
                )
                .child(crate::markdown::render_markdown(t, &v.summary, 12.0))
                .when(!v.thesis.trim().is_empty(), |d| {
                    d.child(crate::markdown::render_markdown(t, &v.thesis, 11.5))
                });
            for s in &v.strategic_actions {
                c = c.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(7.))
                        .w_full()
                        .min_w(px(0.))
                        .child(div().mt(px(7.)).w(px(4.)).h(px(4.)).rounded(px(99.)).bg(rgb(t.accent)).flex_none())
                        .child(div().flex_1().min_w(px(0.)).child(crate::markdown::render_inline(t, crate::markdown::strip_list_prefix(s), 11.5, t.text))),
                );
            }
            for r in &v.risk_alerts {
                c = c.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(7.))
                        .w_full()
                        .min_w(px(0.))
                        .child(div().mt(px(7.)).w(px(4.)).h(px(4.)).rounded(px(99.)).bg(rgb(t.warn)).flex_none())
                        .child(div().flex_1().min_w(px(0.)).child(crate::markdown::render_inline(t, crate::markdown::strip_list_prefix(r), 11.5, t.text))),
                );
            }
        }
        c
    };
    root = root.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(14.))
            .items_start()
            .w_full()
            .child(ver("研究经理", &a.research_plan))
            .child(ver("交易员提案", &a.trader)),
    );
    if !a.quality_notes.is_empty() {
        let mut qn = div().flex().flex_col().gap(px(3.)).w_full();
        for n in &a.quality_notes {
            qn = qn.child(crate::markdown::render_inline(t, &format!("· {n}"), 11.0, t.muted));
        }
        root = root.child(card(t).child(section_header(t, "质量与记录", None)).child(qn));
    }
    if !a.trace.is_empty() {
        let mut rows = div().flex().flex_col().gap(px(1.)).w_full()
            .child(table_header(t, &[("阶段", 120.0, false), ("工具/数据", 170.0, false), ("状态", 64.0, false), ("明细", 0.0, true)]));
        for (i, step) in a.trace.iter().enumerate() {
            let color = match step.status.as_str() { "ok" => t.good, "missing" | "fallback" => t.warn, _ => t.muted };
            let cells = vec![
                Cell::w(&step.stage, 120.),
                Cell::w(&step.tool, 170.).color(t.muted),
                Cell::w(&step.status, 64.).color(color),
                Cell::flex(&step.detail),
            ];
            rows = rows.child(table_row(t, &cells, i % 2 == 1));
        }
        root = root.child(card(t).child(section_header(t, "工具调用轨迹", None).child(ro_meta_badge(t, format!("{} 步", a.trace.len())))).child(rows));
    }
    root
}

fn performance_section(t: crate::theme::Theme, p: &vernier_core::domain::PerformanceStats) -> Div {
    if p.total_decisions == 0 {
        return card(t).child(section_header(t, "历史决策绩效", None).child(tag(t, "0 条", t.muted))).child(empty_state(t, "暂无已结算决策"));
    }
    let mut recs = div().flex().flex_col().gap(px(1.)).w_full();
    for (i, r) in p.records.iter().rev().take(12).enumerate() {
        let cells = vec![
            Cell::w(&r.date, 86.).color(t.muted), Cell::w(format!("{} {}", r.symbol, r.name), 140.).bold(), Cell::w(&r.rating, 110.).color(t.accent), Cell::w(format!("{:.2}", r.price), 64.),
            Cell::w(r.forward_5d_return.map(|x| format!("{:+.2}%", x)).unwrap_or_else(|| "待结算".into()), 84.).color(r.forward_5d_return.map(|x| t.change_color(x)).unwrap_or(t.muted)),
            Cell::w(r.alpha_5d.map(|x| format!("{:+.2}%", x)).unwrap_or_else(|| "--".into()), 84.).color(r.alpha_5d.map(|x| t.change_color(x)).unwrap_or(t.muted)),
            Cell::w(r.resolved_date.clone().unwrap_or_default(), 0.).color(t.muted),
        ];
        recs = recs.child(table_row(t, &cells, i % 2 == 1));
    }
    card(t)
        .child(section_header(t, "历史决策绩效（5 日统计）", None).child(tag(t, format!("{} 条", p.total_decisions), t.muted)))
        .child(div().flex().flex_row().gap(px(6.)).flex_wrap().w_full()
            .child(stat(t, "方向准确率", format!("{:.1}%", p.direction_accuracy), Some("剔除持有".into()), None))
            .child(stat(t, "上涨概率", format!("{:.1}%", p.up_rate), None, None))
            .child(stat(t, "跑赢沪深300", format!("{:.1}%", p.outperform_rate), None, None))
            .child(stat(t, "平均5日收益", format!("{:+.2}%", p.avg_return_5d), None, Some(t.change_color(p.avg_return_5d))))
            .child(stat(t, "平均超额", format!("{:+.2}%", p.avg_alpha_5d), None, Some(t.change_color(p.avg_alpha_5d)))))
        .when_some(p.warning.clone(), |d, w| d.child(banner(t, &w, t.warn)))
        .child(table_header(t, &[("日期", 86.0, false), ("股票", 140.0, false), ("评级", 110.0, false), ("记录价", 64.0, false), ("5日收益", 84.0, false), ("超额", 84.0, false), ("结算日", 0.0, true)]))
        .child(recs)
}

#[derive(Clone)]
struct TeamBusyView {
    team_name: String,
    symbol: String,
    elapsed_secs: u64,
    cancel_requested: bool,
    roles: Vec<TeamRoleProgress>,
    trace: Vec<String>,
    tools: Vec<String>,
    answer: String,
    processed: usize,
    failed: usize,
}

fn truncate_ui(text: &str, max: usize) -> String {
    let cleaned = text.trim();
    if cleaned.chars().count() > max {
        format!("{}…", cleaned.chars().take(max).collect::<String>())
    } else {
        cleaned.to_string()
    }
}

fn dedup_role_count(ids: &[String]) -> usize {
    let mut seen = std::collections::HashSet::new();
    ids.iter().filter(|id| !id.trim().is_empty() && seen.insert(id.trim().to_string())).count()
}

fn team_status_color(t: crate::theme::Theme, status: TeamRoleStatus) -> u32 {
    match status {
        TeamRoleStatus::Pending => t.muted,
        TeamRoleStatus::Running => t.accent,
        TeamRoleStatus::Done => t.good,
        TeamRoleStatus::Failed => t.up,
    }
}

fn team_trace_box(t: crate::theme::Theme, lines: &[String]) -> Div {
    let mut box_el = div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .w_full()
        .p(px(8.))
        .rounded(px(7.))
        .bg(rgb(t.surface2))
        .border_1()
        .border_color(rgb(t.border_soft));
    if lines.is_empty() {
        box_el = box_el.child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("暂无脱敏轨迹"));
    } else {
        for line in lines {
            box_el = box_el.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(rgb(t.muted))
                    .child(line.clone()),
            );
        }
    }
    box_el
}

fn agents_history_card(
    t: crate::theme::Theme,
    history: &[vernier_core::domain::AgentAnalysis],
    cx: &mut Context<VernierApp>,
) -> Div {
    let mut list = div().flex().flex_col().gap(px(6.)).w_full().min_w(px(0.));
    if history.is_empty() {
        list = list.child(empty_state(
            t,
            "暂无历史调研记录；在上方配置目标标的与团队后点击「开始团队分析」。",
        ));
    } else {
        for (i, h) in history.iter().enumerate() {
            let a = h.clone();
            let (rating_cn, _) = parse_rating_parts(&h.final_decision.rating);
            let rating_color = rating_semantic_color(t, &h.final_decision.rating);
            let rating_bg = if rating_color == t.up {
                t.up_soft
            } else if rating_color == t.down {
                t.down_soft
            } else {
                t.surface
            };
            list = list.child(
                div()
                    .id(eid(format!("ag-hist-row-{i}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .w_full()
                    .min_w(px(0.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(rgb(t.surface2))
                    .border_1()
                    .border_color(rgb(t.border_soft))
                    .cursor_pointer()
                    .hover(move |s| s.border_color(rgb(t.accent)).bg(rgb(t.surface3)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.agents.analysis = Some(a.clone());
                        this.agents.elapsed_ms = None;
                        this.agents.selected_analyst = None;
                        this.agents.view = crate::state::SubPageView::Report;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(t.text))
                                    .whitespace_nowrap()
                                    .child(h.symbol.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(t.text))
                                    .whitespace_nowrap()
                                    .child(h.name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(rgb(rating_bg))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(rating_color))
                                    .whitespace_nowrap()
                                    .child(rating_cn),
                            )
                            .child(quality_badge(t, &h.quality_grade))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(11.))
                                    .text_color(rgb(t.faint))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(h.mode.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.))
                            .flex_none()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(t.faint))
                                    .whitespace_nowrap()
                                    .child(h.generated_at.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(t.accent_text))
                                    .whitespace_nowrap()
                                    .child("查看报告 →"),
                            ),
                    ),
            );
        }
    }

    card(t)
        .p(px(18.))
        .gap(px(12.))
        .child(
            section_header(t, "历史调研记录", Some("点击任意记录进入完整结论报告"))
                .child(ro_meta_badge(t, format!("{} 份", history.len()))),
        )
        .child(list)
}

fn agents_report_nav_bar(
    t: crate::theme::Theme,
    a: &vernier_core::domain::AgentAnalysis,
    cx: &mut Context<VernierApp>,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .min_w(px(0.))
                .child(
                    btn(t, "ag-back-home", "← 返回多智能体主页", false, false).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.agents.view = crate::state::SubPageView::Home;
                            this.agents.selected_analyst = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(t.muted))
                                .whitespace_nowrap()
                                .child("多智能体"),
                        )
                        .child(div().text_size(px(12.)).text_color(rgb(t.faint)).child("/"))
                        .child(
                            div()
                                .min_w(px(0.))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(t.text))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(format!("{} {}", a.symbol, a.name)),
                        ),
                ),
        )
        .child(
            btn(t, "ag-new-research", "+ 发起新调研", true, false).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.agents.view = crate::state::SubPageView::Home;
                    this.agents.selected_analyst = None;
                    cx.notify();
                },
            )),
        )
}

impl VernierApp {
    fn page_agents_dsh(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let mut root = div().flex().flex_col().gap(px(14.)).w_full().min_w(px(0.));
        let dsh_model_ready = crate::dsh_ui::model_ready(&self.settings);
        let model_label = self.settings.agent_dsh().selection_label();
        let teams = self.dsh.teams.clone();
        let subagents = self.dsh.subagents.clone();
        let selected_team_id = self.dsh.team.selected_team.clone();
        let team_roles = self.dsh.team.selected_roles(&teams, &subagents);
        let selected_team = teams.iter().find(|x| x.id == selected_team_id).cloned();
        let busy = self.dsh.team.busy.as_ref().map(|b| TeamBusyView {
            team_name: b.team_name.clone(),
            symbol: b.symbol.clone(),
            elapsed_secs: b.started.elapsed().as_secs(),
            cancel_requested: b.cancel_requested(),
            roles: b.roles.clone(),
            trace: b.trace.clone(),
            tools: b.tools.clone(),
            answer: b.answer.clone(),
            processed: b.processed(),
            failed: b.failed(),
        });
        let server_ready = self.dsh.server.is_some();
        let server_error = self.dsh.server_error.clone();
        let team_error = self.dsh.team.error.clone();
        let team_notice = self.dsh.team.notice.clone();
        let history = self.agents.history.clone();
        let analysis = self.agents.analysis.clone();
        let perf = self.agents.perf.clone();
        let elapsed_ms = self.agents.elapsed_ms;

        // ---------------------------------------------------------------- 运行中视图
        if let Some(b) = &busy {
            let cancel_requested = b.cancel_requested;
            let stop_ctrl = btn_icon(
                t,
                "ag-dsh-stop",
                Icon::Stop,
                if cancel_requested { "取消中…" } else { "停止" },
                false,
                cancel_requested,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_stop_team(cx)));
            root = root.child(page_title(t, "多智能体", "DSH 本地团队协作", Some(div().child(stop_ctrl))));

            let mut live = card(t).p(px(18.)).child(
                section_header(
                    t,
                    &format!("DSH 团队运行中 · {}", b.symbol),
                    Some("实时子代理进度、工具调用与取消状态"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(ro_meta_badge(t, format!("团队 {}", b.team_name)))
                        .child(tag(
                            t,
                            if b.cancel_requested { "取消中…" } else { "运行中" },
                            if b.cancel_requested { t.warn } else { t.accent },
                        ))
                        .when(b.failed > 0, |d| d.child(tag(t, format!("失败 {}", b.failed), t.up))),
                ),
            );
            let total = b.roles.len().max(1) as f32;
            live = live.child(
                div()
                    .h(px(6.))
                    .w_full()
                    .rounded(px(99.))
                    .overflow_hidden()
                    .bg(rgb(t.surface3))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative((b.processed as f32 / total).clamp(0.0, 1.0)))
                            .rounded(px(99.))
                            .bg(rgb(t.accent)),
                    ),
            );
            live = live.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .flex_wrap()
                    .w_full()
                    .child(stat(t, "进度", format!("{}/{}", b.processed, b.roles.len()), Some("已完成 / 所选角色".into()), None))
                    .child(stat(t, "失败角色", format!("{}", b.failed), Some("错误单列".into()), Some(if b.failed > 0 { t.up } else { t.muted })))
                    .child(stat(t, "耗时", format!("{}s", b.elapsed_secs), None, None))
                    .child(stat(t, "最新工具", b.tools.last().cloned().unwrap_or_else(|| "--".into()), None, None)),
            );

            let mut role_grid = div().flex().flex_row().gap(px(6.)).flex_wrap().w_full();
            for role in &b.roles {
                let color = team_status_color(t, role.status);
                let mut card_el = card(t).min_w(px(180.)).max_w(px(260.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(5.))
                            .w_full()
                            .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(role.name.clone()))
                            .child(tag(t, role.status.label(), color)),
                    )
                    .child(div().font_family("JetBrains Mono").text_size(px(9.5)).text_color(rgb(t.faint)).child(role.id.clone()));
                if let Some(tool) = &role.last_tool {
                    card_el = card_el.child(div().text_size(px(10.)).text_color(rgb(t.accent)).child(format!("工具：{tool}")));
                } else if role.status == TeamRoleStatus::Running {
                    card_el = card_el.child(div().text_size(px(10.)).text_color(rgb(t.muted)).child("等待工具/模型返回…"));
                }
                if role.status == TeamRoleStatus::Failed {
                    if let Some(detail) = &role.detail {
                        card_el = card_el.child(div().text_size(px(10.)).text_color(rgb(t.warn)).child(detail.clone()));
                    }
                }
                role_grid = role_grid.child(card_el);
            }
            live = live.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("子代理进度"))
                            .child(ro_meta_badge(t, format!("{} 位", b.roles.len()))),
                    )
                    .child(role_grid),
            );

            if !b.tools.is_empty() {
                let mut tool_row = div().flex().flex_row().items_center().gap(px(4.)).flex_wrap().w_full()
                    .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child("已调用工具："));
                for tool in &b.tools {
                    tool_row = tool_row.child(ro_meta_badge(t, tool.clone()));
                }
                live = live.child(tool_row);
            }

            let failed_roles: Vec<&TeamRoleProgress> = b.roles.iter().filter(|r| r.status == TeamRoleStatus::Failed).collect();
            if !failed_roles.is_empty() {
                let mut err_box = div().flex().flex_col().gap(px(3.)).w_full().p(px(8.)).rounded(px(7.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.up));
                for role in failed_roles {
                    err_box = err_box.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(t.warn))
                            .child(format!("{} ({})：{}", role.name, role.id, role.detail.clone().unwrap_or_else(|| "角色失败".into()))),
                    );
                }
                live = live.child(err_box);
            }

            if !b.answer.trim().is_empty() {
                live = live.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(t.surface2))
                        .border_1()
                        .border_color(rgb(t.border_soft))
                        .child(crate::markdown::render_markdown(t, &b.answer, 12.5)),
                );
            }
            let recent_trace: Vec<String> = if b.trace.len() > 12 {
                b.trace[b.trace.len() - 12..].to_vec()
            } else {
                b.trace.clone()
            };
            live = live.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .w_full()
                    .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child("实时轨迹"))
                    .child(team_trace_box(t, &recent_trace)),
            );
            return root.child(live);
        }

        // ---------------------------------------------------------------- 报告详情页 / 分析师详情页
        if self.agents.view == crate::state::SubPageView::Report {
            if let Some(a) = &analysis {
                if let Some(idx) = self.agents.selected_analyst.filter(|&i| i < a.analysts.len()) {
                    return root.child(analyst_detail_view(t, a, idx, cx));
                }
                let total = a.analysts.len().max(a.llm_roles_ok).max(1);
                return root
                    .child(agents_report_nav_bar(t, a, cx))
                    .when_some(team_notice.clone(), |d, n| d.child(banner(t, &n, t.accent)))
                    .child(analysis_sections(t, a, elapsed_ms, total, cx));
            }
            self.agents.view = crate::state::SubPageView::Home;
            self.agents.selected_analyst = None;
        }

        // ---------------------------------------------------------------- 功能主页（Home）
        let header_right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .flex_wrap()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(status_dot_sm(if dsh_model_ready && server_ready {
                        t.good
                    } else {
                        t.warn
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(t.muted))
                            .whitespace_nowrap()
                            .child(if dsh_model_ready {
                                format!("DSH {model_label}")
                            } else {
                                "DSH 未就绪".to_string()
                            }),
                    ),
            )
            .child(
                btn(t, "ag-dsh-assets", "管理团队与角色", false, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_open_assets(cx))),
            );
        root = root.child(page_title(t, "多智能体", "DSH 本地团队协作", Some(header_right)));

        if let Some(err) = server_error.clone() {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .child(div().flex_1().min_w(px(0.)).child(banner(
                        t,
                        &format!("DSH 本地运行时启动失败：{err}"),
                        t.up,
                    )))
                    .child(
                        btn(t, "ag-dsh-retry", "重试启动", false, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.retry_dsh_server(cx))),
                    ),
            );
        } else if !server_ready {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .child(div().flex_1().min_w(px(0.)).child(banner(
                        t,
                        "DSH 本地运行时未启动，请重试启动。",
                        t.warn,
                    )))
                    .child(
                        btn(t, "ag-dsh-retry", "重试启动", false, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.retry_dsh_server(cx))),
                    ),
            );
        }
        if !dsh_model_ready {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .child(div().flex_1().min_w(px(0.)).child(banner(t, &default_team_model_not_ready_message(), t.warn)))
                    .child(
                        btn(t, "ag-dsh-go-settings", "去设置", false, false).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.settings_state.tab = 4;
                                this.navigate(Page::Settings, cx);
                            },
                        )),
                    ),
            );
        }
        if let Some(e) = &team_error {
            root = root.child(banner(t, e, t.warn));
        }
        if let Some(n) = &team_notice {
            root = root.child(banner(t, n, t.accent));
        }

        // 主卡片：新一轮团队调研配置
        let quick_fill = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("快捷填充："))
            .child(chip_btn(t, "ag-fill-600519", "600519 贵州茅台", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("600519", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "ag-fill-300750", "300750 宁德时代", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("300750", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "ag-fill-002594", "002594 比亚迪", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("002594", cx));
                cx.notify();
            })));

        let mut team_section = div().flex().flex_col().gap(px(8.)).w_full();
        if teams.is_empty() {
            team_section = team_section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(rgb(t.surface2))
                    .child(div().flex_1().text_size(px(12.)).text_color(rgb(t.muted)).child("暂无可用团队，请先在「助理与资产 → 团队」中新建或重置默认团队。"))
                    .child(
                        btn(t, "ag-dsh-edit-team-empty", "编辑团队资产", false, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_open_assets(cx))),
                    ),
            );
        } else {
            let mut chips = div().flex().flex_row().items_center().gap(px(6.)).flex_wrap().w_full();
            for team in &teams {
                let id = team.id.clone();
                let name = if team.name.trim().is_empty() { team.id.clone() } else { team.name.clone() };
                let count = dedup_role_count(&team.subagents);
                let active = team.id == selected_team_id;
                let shown = if active {
                    format!("✓ {name} · {count} 位角色")
                } else {
                    format!("{name} · {count} 位角色")
                };
                chips = chips.child(
                    chip_btn(t, eid(format!("ag-team-{}", team.id)), shown, active)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.dsh_select_team(id.clone(), cx))),
                );
            }
            team_section = team_section.child(chips);
        }

        if let Some(team) = &selected_team {
            let name = if team.name.trim().is_empty() { team.id.clone() } else { team.name.clone() };
            let mut roles_row = div().flex().flex_row().items_center().gap(px(5.)).flex_wrap().w_full();
            if team_roles.is_empty() {
                roles_row = roles_row.child(tag(t, "未选择角色：请先编辑团队资产勾选子代理", t.warn));
            }
            for (id, role_name) in &team_roles {
                let label = if role_name == id { id.clone() } else { role_name.clone() };
                roles_row = roles_row.child(ro_meta_badge(t, label));
            }
            team_section = team_section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(rgb(t.surface2))
                    .border_1()
                    .border_color(rgb(t.border_soft))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .flex_wrap()
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .flex_wrap()
                                    .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(name))
                                    .child(ro_mono_meta(t, team.id.clone()))
                                    .child(ro_meta_badge(t, format!("{} 位角色", team_roles.len())))
                                    .child(ro_meta_badge(t, format!("主控工具 {} 项", team.tools.len())))
                                    .child(ro_meta_badge(t, format!("技能 {} 项", team.skills.len())))
                                    .when_some(team.model.clone(), |d, m| d.child(ro_meta_badge(t, format!("偏好 {m}")))),
                            )
                            .child(
                                div()
                                    .id("ag-edit-team-roles")
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(t.accent_text))
                                    .cursor_pointer()
                                    .hover(move |s| s.opacity(0.8))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_open_assets(cx)))
                                    .child("自定义角色与团队 →"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .line_height(px(17.))
                            .text_color(rgb(t.muted))
                            .child(truncate_ui(&team.body, 160)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .w_full()
                            .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("本次参与角色"))
                            .child(roles_row),
                    ),
            );
        }

        let team_summary_label = selected_team
            .as_ref()
            .map(|x| {
                let name = if x.name.trim().is_empty() { &x.id } else { &x.name };
                format!(
                    "将使用「{name}」（{} 位角色）· {}",
                    team_roles.len(),
                    if dsh_model_ready { format!("DSH {model_label}") } else { "DSH 未就绪".into() }
                )
            })
            .unwrap_or_else(|| "请先选择团队".into());

        let config_card = card(t)
            .p(px(20.))
            .gap(px(16.))
            .child(section_header(
                t,
                "新一轮团队调研",
                Some("先配置目标标的与智能体团队，确认后再启动分析"),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("目标标的"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .flex_wrap()
                            .w_full()
                            .child(div().w(px(280.)).child(self.agents_input.clone()))
                            .child(quick_fill),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("团队与角色"))
                            .child(ro_meta_badge(t, format!("{} 个团队", teams.len()))),
                    )
                    .child(team_section),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .w_full()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(rgb(t.border_soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .text_size(px(11.5))
                            .text_color(rgb(t.muted))
                            .child(team_summary_label),
                    )
                    .child(
                        btn_icon(t, "ag-run", Icon::Play, "开始团队分析", true, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_agents(cx))),
                    ),
            );
        root = root.child(config_card);
        root = root.child(agents_history_card(t, &history, cx));
        if let Some(p) = &perf {
            root = root.child(performance_section(t, p));
        }
        root.child(
            div()
                .w_full()
                .pt(px(2.))
                .text_size(px(10.5))
                .text_color(rgb(t.faint))
                .child("本地存储：data_dir/dsh-agent/ · 知识库与记忆可能随授权工具结果发送给 DSH 模型"),
        )
    }

    pub fn page_agents(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme();
        if self.settings.dsh_agent_enabled {
            return self.page_agents_dsh(t, cx);
        }
        let mut root = div().flex().flex_col().gap(px(14.)).w_full().min_w(px(0.));
        let llm_cfg = self.settings.llm_with_proxy();
        let llm_ready = llm_cfg.is_ready();
        let brand = llm_cfg.display_brand();

        // 运行中视图
        if self.agents.running {
            root = root.child(page_title(t, "多智能体", "传统多智能体协作", None));
            return root.child(
                card(t)
                    .p(px(18.))
                    .child(empty_state(t, &format!("多智能体正在协作分析 {}…", self.agents.symbol)))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(t.muted))
                            .child(if llm_ready && self.agents.use_llm {
                                format!("7 位分析师 → 多空辩论 → 研究经理 → 交易员 → 三方风控 → 组合经理（{brand} 参与）")
                            } else {
                                "使用规则引擎逐位分析师计算中…".to_string()
                            }),
                    )
                    .child(workflow_strip(t, true)),
            );
        }

        // 报告详情页 / 分析师详情页
        if self.agents.view == crate::state::SubPageView::Report {
            if let Some(a) = self.agents.analysis.clone() {
                if let Some(idx) = self.agents.selected_analyst.filter(|&i| i < a.analysts.len()) {
                    return root.child(analyst_detail_view(t, &a, idx, cx));
                }
                let legacy_total = a.analysts.len().max(a.llm_roles_ok).max(1);
                return root
                    .child(agents_report_nav_bar(t, &a, cx))
                    .child(analysis_sections(t, &a, self.agents.elapsed_ms, legacy_total, cx));
            }
            self.agents.view = crate::state::SubPageView::Home;
            self.agents.selected_analyst = None;
        }

        // 功能主页（Home）
        let header_right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(status_dot_sm(if llm_ready { t.good } else { t.muted }))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(t.muted))
                    .whitespace_nowrap()
                    .child(if llm_ready {
                        format!("{brand} 可用")
                    } else {
                        "规则引擎模式".to_string()
                    }),
            );
        root = root.child(page_title(t, "多智能体", "多智能体协作研判", Some(header_right)));

        if let Some(e) = &self.agents.error {
            root = root.child(banner(t, &format!("分析失败：{e}"), t.up));
        }

        let quick_fill = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("快捷填充："))
            .child(chip_btn(t, "ag-fill-600519", "600519 贵州茅台", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("600519", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "ag-fill-300750", "300750 宁德时代", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("300750", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "ag-fill-002594", "002594 比亚迪", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.agents_input.update(cx, |i, cx| i.set_text("002594", cx));
                cx.notify();
            })));

        let llm_active = self.agents.use_llm && llm_ready;
        let legacy_roles = [
            "技术面分析师",
            "基本面分析师",
            "资金流分析师",
            "情绪面分析师",
            "新闻事件分析师",
            "政策监管分析师",
            "风控经理",
        ];
        let mut role_badges = div().flex().flex_row().items_center().gap(px(5.)).flex_wrap().w_full();
        for r in legacy_roles {
            role_badges = role_badges.child(ro_meta_badge(t, r));
        }

        let config_card = card(t)
            .p(px(20.))
            .gap(px(16.))
            .child(section_header(
                t,
                "新一轮协作分析",
                Some("先配置目标标的与推理模式，再启动 7 位分析师协作研判"),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("目标标的"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .flex_wrap()
                            .w_full()
                            .child(div().w(px(280.)).child(self.agents_input.clone()))
                            .child(quick_fill),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("分析引擎与参与角色"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(
                                chip_btn(
                                    t,
                                    "ag-llm",
                                    if llm_active {
                                        format!("✓ 启用 {brand} 大模型推理")
                                    } else {
                                        format!("启用 {brand} 大模型推理")
                                    },
                                    llm_active,
                                )
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.agents.use_llm = !this.agents.use_llm;
                                    cx.notify();
                                })),
                            )
                            .when(!llm_ready, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(t.faint))
                                        .child("当前未配置大模型，将使用规则引擎运行"),
                                )
                            }),
                    )
                    .child(role_badges)
                    .child(workflow_strip(t, false)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .w_full()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(rgb(t.border_soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .text_size(px(11.5))
                            .text_color(rgb(t.muted))
                            .child(if llm_active {
                                format!("将使用 7 位内置分析师 + {brand} 大模型完成协作裁决")
                            } else {
                                "将使用 7 位内置分析师 + 规则引擎完成协作分析".to_string()
                            }),
                    )
                    .child(
                        btn_icon(t, "ag-run", Icon::Play, "开始协作分析", true, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_agents(cx))),
                    ),
            );
        root = root.child(config_card);
        let history = self.agents.history.clone();
        root = root.child(agents_history_card(t, &history, cx));
        if let Some(p) = self.agents.perf.clone() {
            root = root.child(performance_section(t, &p));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rating_chinese_and_english_subtitle() {
        assert_eq!(
            parse_rating_parts("增持 (Overweight)"),
            ("增持".into(), Some("Overweight".into()))
        );
        assert_eq!(
            parse_rating_parts("持有（Neutral）"),
            ("持有".into(), Some("Neutral".into()))
        );
        assert_eq!(parse_rating_parts("观望"), ("观望".into(), None));
    }

    #[test]
    fn deduplicates_summary_and_llm_note() {
        let summary = "营收+56%，经营现金流1141.85亿，PE11.33。（DSH 组合经理）";
        let note = "增持 (Overweight) ｜ 营收+56%，经营现金流1141.85亿，PE11.33。（DSH 组合经理）";
        assert!(is_duplicate_summary(summary, note));
        assert!(!is_duplicate_summary(summary, "补充说明：建议关注季报披露窗口。"));
    }

    #[test]
    fn splits_evidence_source_labels_cleanly() {
        assert_eq!(
            split_evidence_source("行情：最新214.77元，换手1.01%"),
            (Some("行情".into()), "最新214.77元，换手1.01%".into())
        );
        assert_eq!(
            split_evidence_source("[资金流] 2026-12-31主力净流入1.97亿"),
            (Some("资金流".into()), "2026-12-31主力净流入1.97亿".into())
        );
        assert_eq!(
            split_evidence_source("财务F10 2026-09-30 EPS13.94元"),
            (Some("财务F10".into()), "2026-09-30 EPS13.94元".into())
        );
        assert_eq!(
            split_evidence_source("无来源前缀的纯证据描述"),
            (None, "无来源前缀的纯证据描述".into())
        );
    }
}
