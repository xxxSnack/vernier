//! 深度研究：两层结构（「功能主页 Home ↔ 报告详情页 Report」）。
//! Home 展示目标标的配置、推理模式切换、六阶段流水线、本地知识库问答与历史报告列表；
//! Report 专注展示六阶段 Markdown 证据链报告、证据台账、计算校验与冲突缺口，并始终提供 `← 返回主页`。

use crate::icons::Icon;
use crate::state::{SubPageView, VernierApp};
use crate::widgets::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, Animation, AnimationExt, ClickEvent, Context, Div, FontWeight};
use std::time::Duration;

fn format_kb_answer_md(answer: &str, mode: &str) -> String {
    if mode != "llm" {
        answer.replace("\r\n", "\n").replace('\n', "  \n")
    } else {
        answer.to_string()
    }
}

fn research_dot(color: u32) -> Div {
    div()
        .w(px(6.))
        .h(px(6.))
        .rounded(px(99.))
        .bg(rgb(color))
        .flex_none()
}

fn research_pipeline_strip(t: crate::theme::Theme) -> Div {
    let steps = [
        ("01", "数据采集"),
        ("02", "业务质量"),
        ("03", "估值与预期"),
        ("04", "资金筹码"),
        ("05", "风险校验"),
        ("06", "综合结论"),
    ];
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .flex_wrap()
        .w_full();
    for (i, (idx, name)) in steps.iter().enumerate() {
        row = row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(9.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgb(t.surface2))
                .border_1()
                .border_color(rgb(t.border_soft))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.accent_text))
                        .child(*idx),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(t.text))
                        .whitespace_nowrap()
                        .child(*name),
                ),
        );
        if i + 1 < steps.len() {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(t.faint))
                    .child("→"),
            );
        }
    }
    row
}

fn research_history_card(
    t: crate::theme::Theme,
    history: &[vernier_core::domain::ResearchReport],
    cx: &mut Context<VernierApp>,
) -> Div {
    let mut list = div().flex().flex_col().gap(px(6.)).w_full().min_w(px(0.));
    if history.is_empty() {
        list = list.child(empty_state(
            t,
            "暂无历史研究记录；在上方输入目标标的并点击「开始深度研究」。",
        ));
    } else {
        for (i, h) in history.iter().enumerate() {
            let rep = h.clone();
            let grade_color = t.risk_color(&h.quality_grade);
            list = list.child(
                div()
                    .id(eid(format!("rs-hist-row-{i}")))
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
                        this.research.report = Some(rep.clone());
                        this.research.view = SubPageView::Report;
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
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(rgb(t.surface))
                                    .child(research_dot(grade_color))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(t.muted))
                                            .whitespace_nowrap()
                                            .child(format!("Grade {}", h.quality_grade)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(t.faint))
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "证据 {} · 计算 {} · 缺口 {}",
                                        h.evidence.len(),
                                        h.calcs.len(),
                                        h.conflicts.len()
                                    )),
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
                                    .child(h.created_at.clone()),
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
            section_header(t, "历史研究记录", Some("点击任意记录进入完整证据链报告"))
                .child(tag(t, format!("{} 份", history.len()), t.muted)),
        )
        .child(list)
}

impl VernierApp {
    pub fn page_research(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme();
        let llm_cfg = self.settings.llm_with_proxy();
        let llm_ready = llm_cfg.is_ready();
        let brand = llm_cfg.display_brand();
        let mut root = div().flex().flex_col().gap(px(14.)).w_full().min_w(px(0.));

        // 运行中状态：展示清晰的六阶段进度视图
        if self.research.running {
            let status_right = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(research_dot(t.warn))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(t.muted))
                        .child("研究进行中"),
                );
            root = root.child(page_title(t, "深度研究", "六阶段真实证据链", Some(status_right)));
            let steps = ["数据采集", "业务质量", "估值与预期", "资金筹码", "风险校验", "综合结论"];
            let mut list = div().flex().flex_col().gap(px(8.)).w_full();
            for (i, name) in steps.iter().enumerate() {
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .w_full()
                        .child(
                            div()
                                .w(px(7.))
                                .h(px(7.))
                                .rounded(px(99.))
                                .bg(rgb(if i == 0 { t.accent } else { t.border }))
                                .with_animation(
                                    ("rs-step", i),
                                    Animation::new(Duration::from_millis(950))
                                        .repeat()
                                        .with_easing(|x| if x < 0.5 { x * 2.0 } else { (1.0 - x) * 2.0 }),
                                    |el, d| el.opacity(0.4 + 0.6 * d),
                                ),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.5))
                                .text_color(rgb(t.faint))
                                .child(format!("0{}", i + 1)),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(t.text))
                                .child(*name),
                        )
                        .child(div().flex_1().h(px(6.)).child(skeleton(t, if i == 0 { 0.35 } else { 0.18 }, 6.0))),
                );
            }
            return root.child(
                card(t)
                    .p(px(18.))
                    .child(
                        section_header(t, &format!("正在研究 {}", self.research.symbol), None)
                            .child(tag(t, "生成证据台账与计算校验", t.accent)),
                    )
                    .child(list),
            );
        }

        // ---------------------------------------------------------------- 报告详情页（Report）
        if self.research.view == SubPageView::Report {
            if let Some(rep) = self.research.report.clone() {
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
                                btn(t, "rs-back-home", "← 返回深度研究主页", false, false).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.research.view = SubPageView::Home;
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
                                    .child(div().text_size(px(12.)).text_color(rgb(t.muted)).whitespace_nowrap().child("深度研究"))
                                    .child(div().text_size(px(12.)).text_color(rgb(t.faint)).child("/"))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(t.text))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .child(format!("{} {}", rep.symbol, rep.name)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .flex_none()
                            .child(
                                btn_icon(t, "rs-export", Icon::Download, "导出 Markdown", false, false)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.export_research_md(cx))),
                            )
                            .child(
                                btn(t, "rs-new-research", "+ 发起新研究", true, false).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.research.view = SubPageView::Home;
                                        cx.notify();
                                    }),
                                ),
                            ),
                    );
                root = root.child(nav_bar);

                let head = card(t)
                    .p(px(18.))
                    .child(
                        section_header(t, &format!("{} {} · 深度研究报告", rep.symbol, rep.name), None).child(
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
                                        .child(format!("{} · {}", rep.mode, rep.created_at)),
                                )
                                .child(tag(t, format!("Grade {}", rep.quality_grade), t.risk_color(&rep.quality_grade))),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(2.))
                            .flex_wrap()
                            .w_full()
                            .child(metric(t, "阶段", format!("{}", rep.stages.len()), None, None))
                            .child(metric(t, "证据", format!("{}", rep.evidence.len()), None, Some(t.accent)))
                            .child(metric(t, "计算", format!("{}", rep.calcs.len()), None, Some(t.ma10)))
                            .child(metric(
                                t,
                                "缺口 / 冲突",
                                format!("{}", rep.conflicts.len()),
                                None,
                                Some(if rep.conflicts.is_empty() { t.good } else { t.warn }),
                            )),
                    );
                root = root.child(head);

                let mut stages = div().flex().flex_col().gap(px(10.)).w_full();
                for (i, st) in rep.stages.iter().enumerate() {
                    stages = stages.child(
                        card(t)
                            .p(px(16.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .w_full()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .w(px(24.))
                                                    .h(px(24.))
                                                    .rounded(px(7.))
                                                    .bg(rgb(t.accent_soft))
                                                    .border_1()
                                                    .border_color(rgb(t.accent))
                                                    .text_color(rgb(t.accent_text))
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .child(format!("{}", i + 1)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(t.text))
                                                    .child(st.title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(rgb(t.faint))
                                                    .child(st.stage.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(tag(t, format!("证据 {}", st.evidence_ids.len()), t.accent))
                                            .child(tag(t, format!("计算 {}", st.calc_ids.len()), t.ma10)),
                                    ),
                            )
                            .child(crate::markdown::render_markdown(t, &st.summary, 12.5))
                            .when(!st.notes.is_empty(), |d| {
                                d.child({
                                    let mut n = div().flex().flex_col().gap(px(3.)).w_full();
                                    for x in &st.notes {
                                        n = n.child(crate::markdown::render_inline(
                                            t,
                                            &format!("· {x}"),
                                            11.0,
                                            t.muted,
                                        ));
                                    }
                                    n
                                })
                            }),
                    );
                }
                root = root.child(stages);

                // 证据台账
                let ev_cols = [
                    ("ID", 40.0, false),
                    ("阶段", 74.0, false),
                    ("字段", 150.0, false),
                    ("值", 0.0, true),
                    ("期间", 98.0, false),
                    ("来源", 200.0, false),
                    ("层级", 84.0, false),
                ];
                let mut ev_rows = div().flex().flex_col().gap(px(1.)).w_full();
                for (i, e) in rep.evidence.iter().enumerate() {
                    let cells = vec![
                        Cell::w(&e.id, 40.),
                        Cell::w(&e.stage, 74.),
                        Cell::w(&e.field, 150.),
                        Cell::flex(&e.value),
                        Cell::w(e.period.chars().take(18).collect::<String>(), 98.),
                        Cell::w(e.source.chars().take(34).collect::<String>(), 200.),
                        Cell::w(&e.tier, 84.).color(if e.tier == "已披露证实" {
                            t.good
                        } else if e.tier == "有依据的推断" {
                            t.accent
                        } else {
                            t.warn
                        }),
                    ];
                    ev_rows = ev_rows.child(table_row(t, &cells, i % 2 == 1));
                }
                root = root.child(
                    card(t)
                        .child(
                            section_header(t, "证据台账", None)
                                .child(tag(t, format!("{} 条", rep.evidence.len()), t.accent)),
                        )
                        .child(table_header(t, &ev_cols))
                        .child(ev_rows),
                );

                // 计算记录
                let calc_cols = [
                    ("ID", 40.0, false),
                    ("阶段", 74.0, false),
                    ("名称", 140.0, false),
                    ("公式", 220.0, false),
                    ("值", 100.0, false),
                    ("单位", 54.0, false),
                    ("状态", 50.0, false),
                    ("输入 / 备注", 0.0, true),
                ];
                let mut calc_rows = div().flex().flex_col().gap(px(1.)).w_full();
                for (i, c) in rep.calcs.iter().enumerate() {
                    let cells = vec![
                        Cell::w(&c.id, 40.),
                        Cell::w(&c.stage, 74.),
                        Cell::w(&c.name, 140.),
                        Cell::w(&c.formula, 220.),
                        Cell::w(format!("{:.4}", c.value), 100.),
                        Cell::w(&c.unit, 54.),
                        Cell::w(&c.status, 50.).color(if c.status == "ok" { t.good } else { t.up }),
                        Cell::flex(format!("{} | {}", c.inputs.join(", "), c.note)),
                    ];
                    calc_rows = calc_rows.child(table_row(t, &cells, i % 2 == 1));
                }
                root = root.child(
                    card(t)
                        .child(
                            section_header(t, "计算记录", None)
                                .child(tag(t, format!("{} 条", rep.calcs.len()), t.ma10)),
                        )
                        .child(table_header(t, &calc_cols))
                        .child(calc_rows),
                );

                if !rep.conflicts.is_empty() {
                    let mut c = div().flex().flex_col().gap(px(5.)).w_full();
                    for x in &rep.conflicts {
                        c = c.child(crate::markdown::render_inline(
                            t,
                            &format!("⚠ {x}"),
                            12.0,
                            t.warn,
                        ));
                    }
                    root = root.child(
                        card(t)
                            .child(
                                section_header(t, "冲突与数据缺口", None)
                                    .child(tag(t, format!("{} 条", rep.conflicts.len()), t.warn)),
                            )
                            .child(c),
                    );
                }

                root = root.child(
                    card(t)
                        .p(px(18.))
                        .child(
                            section_header(t, "Markdown 完整报告", None)
                                .child(tag(t, "data/reports", t.muted)),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w(px(0.))
                                .p(px(14.))
                                .rounded(px(8.))
                                .bg(rgb(t.surface2))
                                .border_1()
                                .border_color(rgb(t.border_soft))
                                .child(crate::markdown::render_markdown(t, &rep.report_md, 12.5)),
                        ),
                );

                return root;
            }
            // 若无报告可显示，回退到主页
            self.research.view = SubPageView::Home;
        }

        // ---------------------------------------------------------------- 功能主页（Home）
        let status_right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(research_dot(if llm_ready { t.good } else { t.muted }))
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
        root = root.child(page_title(t, "深度研究", "六阶段真实证据链", Some(status_right)));

        if let Some(e) = &self.research.error {
            root = root.child(banner(t, &format!("研究失败：{e}"), t.up));
        }

        // 主卡片：发起深度研究参数配置
        let quick_fill = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("快捷填充："))
            .child(chip_btn(t, "rs-fill-600519", "600519 贵州茅台", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.research_input.update(cx, |i, cx| i.set_text("600519", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "rs-fill-300750", "300750 宁德时代", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.research_input.update(cx, |i, cx| i.set_text("300750", cx));
                cx.notify();
            })))
            .child(chip_btn(t, "rs-fill-002594", "002594 比亚迪", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.research_input.update(cx, |i, cx| i.set_text("002594", cx));
                cx.notify();
            })));

        let mode_active = self.research.use_llm && llm_ready;
        let summary_text = if mode_active {
            format!("将使用 {brand} 分阶段摘要与综合裁决，并自动保存证据台账与 Markdown 报告")
        } else {
            "将使用规则引擎生成六阶段证据链报告（可在系统设置 → AI 模型中配置大模型）".to_string()
        };

        let config_card = card(t)
            .p(px(20.))
            .gap(px(16.))
            .child(section_header(
                t,
                "发起深度研究",
                Some("先配置目标标的与推理模式，再启动六阶段证据链分析"),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.text))
                            .child("目标标的"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .flex_wrap()
                            .w_full()
                            .child(div().w(px(280.)).child(self.research_input.clone()))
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
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(t.text))
                            .child("推理模式与流程"),
                    )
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
                                    "rs-llm",
                                    if mode_active {
                                        format!("✓ {brand} 分阶段摘要已开启")
                                    } else {
                                        format!("启用 {brand} 分阶段摘要")
                                    },
                                    mode_active,
                                )
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.research.use_llm = !this.research.use_llm;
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
                    .child(research_pipeline_strip(t)),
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
                            .child(summary_text),
                    )
                    .child(
                        btn_icon(t, "rs-run", Icon::Play, "开始深度研究", true, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_research(cx))),
                    ),
            );
        root = root.child(config_card);

        // 本地 RAG 知识库问答（保留在主页）
        let mut kb_card = card(t)
            .p(px(18.))
            .child(
                section_header(t, "本地知识库问答", Some("RAG · 研究报告 / 公告 / 新闻"))
                    .child(tag(
                        t,
                        if llm_ready { "LLM 总结可用" } else { "抽取式引用" },
                        if llm_ready { t.accent } else { t.muted },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(8.))
                    .flex_wrap()
                    .w_full()
                    .child(div().flex_1().min_w(px(280.)).child(field(t, "问题", self.kb_input.clone())))
                    .child(
                        btn(
                            t,
                            "kb-ask",
                            if self.research.kb_running { "检索中…" } else { "检索回答" },
                            false,
                            self.research.kb_running,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_kb_answer(cx))),
                    )
                    .child(
                        btn(
                            t,
                            "kb-sync",
                            if self.research.kb_syncing { "同步中…" } else { "同步当前股票资讯" },
                            false,
                            self.research.kb_syncing,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sync_kb_symbol(cx))),
                    ),
            );
        if let Some(e) = &self.research.kb_error {
            kb_card = kb_card.child(banner(t, &format!("知识库：{e}"), t.warn));
        }
        if let Some(ans) = &self.research.kb_answer {
            kb_card = kb_card
                .child(divider(t))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(tag(
                            t,
                            if ans.mode == "llm" { "LLM · 带引用" } else { "抽取式 · 带引用" },
                            t.accent,
                        ))
                        .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(ans.note.clone())),
                )
                .child(crate::markdown::render_markdown(
                    t,
                    &format_kb_answer_md(&ans.answer, &ans.mode),
                    12.5,
                ));
        }
        if !self.research.kb_hits.is_empty() {
            kb_card = kb_card
                .child(divider(t))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.muted))
                        .child(format!("引用片段（{}）", self.research.kb_hits.len())),
                );
            for (i, h) in self.research.kb_hits.iter().take(5).enumerate() {
                kb_card = kb_card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .w_full()
                        .p(px(9.))
                        .rounded(px(7.))
                        .bg(rgb(t.surface2))
                        .border_1()
                        .border_color(rgb(t.border_soft))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .flex_wrap()
                                .child(tag(t, format!("[{}]", i + 1), t.accent))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(t.text))
                                        .child(h.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(rgb(t.faint))
                                        .child(format!("{} · {} · score {:.2}", h.source, h.date, h.score)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(t.muted))
                                .child(h.text.chars().take(240).collect::<String>()),
                        ),
                );
            }
        } else if self.research.kb_answer.is_none() && !self.research.kb_running {
            kb_card = kb_card.child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(t.faint))
                    .child("深度研究报告会自动入库；也可点击「同步当前股票资讯」拉取公告与新闻。"),
            );
        }
        root = root.child(kb_card);

        // 历史研究记录列表（位于主页下方）
        let history = self.research.history.clone();
        root.child(research_history_card(t, &history, cx))
    }
}
