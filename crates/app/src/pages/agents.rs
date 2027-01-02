//! 多智能体：7 位 A 股分析师 → 质量门禁 → 多空辩论 → 研究经理 → 交易员 → 三方风控 → 组合经理；真实决策绩效。

use crate::dsh_team::{default_team_model_not_ready_message, TeamRoleProgress, TeamRoleStatus};
use crate::state::{Page, VernierApp};
use crate::widgets::*;
use gpui::prelude::*;
use crate::icons::{icon, Icon};
use gpui::{div, linear_color_stop, linear_gradient, px, rgb, Animation, AnimationExt, ClickEvent, Context, Div, FontWeight};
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

fn quality_score(q: &str) -> f64 {
    match q {
        "A" => 92.0,
        "B" => 80.0,
        "C" => 66.0,
        "D" => 50.0,
        "F" => 30.0,
        _ => 62.0,
    }
}

fn analysis_mode_brand(a: &vernier_core::domain::AgentAnalysis) -> &'static str {
    // 团队模式由 agent_team 固定写入 `DSH 团队协作`；其余均为内置多智能体/规则引擎结果。
    if a.mode.contains("DSH 团队") {
        "DSH"
    } else {
        "内置"
    }
}

fn agent_metrics(t: crate::theme::Theme, a: Option<&vernier_core::domain::AgentAnalysis>, elapsed_ms: Option<u64>) -> Div {
    let (consensus, confidence, split, elapsed, votes) = match a {
        Some(a) => {
            let (bull, bear, neutral) = stance_counts(a);
            let total = bull + bear + neutral;
            let consensus = if total == 0 { "--".to_string() } else if bull >= bear && bull >= neutral { format!("偏多 {}/{}", bull, total) } else if bear >= bull && bear >= neutral { format!("偏空 {}/{}", bear, total) } else { format!("中性 {}/{}", neutral, total) };
            let conf_score = match a.final_decision.confidence.as_str() { "高" => 88.0, "中" => 62.0, "低" => 35.0, _ => 50.0 };
            let split = format!("多 {} / 空 {} / 中 {}", bull, bear, neutral);
            (consensus, format!("{} · {:.0}", a.final_decision.confidence, conf_score), split, elapsed_ms.map(|ms| format!("{:.1}s", ms as f64 / 1000.0)).unwrap_or_else(|| "已记录".into()), format!("{} 票", total))
        }
        None => ("--".to_string(), "待运行".into(), "--".into(), if elapsed_ms.is_some() { "运行中" } else { "--" }.into(), "--".into()),
    };
    div().flex().flex_row().gap(px(6.)).flex_wrap().w_full()
        .child(stat(t, "共识", consensus, Some("分析师立场汇总".into()), None))
        .child(stat(t, "置信度", confidence, Some("最终裁决".into()), None))
        .child(stat(t, "投票分布", votes, Some(split), None))
        .child(stat(t, "耗时", elapsed, Some("本次协作".into()), None))
}

fn agent_side_panel(
    t: crate::theme::Theme,
    a: Option<&vernier_core::domain::AgentAnalysis>,
    elapsed_ms: Option<u64>,
    role_preview: &[(String, String)],
    role_total: usize,
    role_unit: &str,
) -> Div {
    let metrics_card = card(t).w(px(300.)).flex_none()
        .child(section_header(t, "协作面板", None).child(tag(t, if a.is_some() { "已完成" } else { "待运行" }, if a.is_some() { t.good } else { t.muted })))
        .child(agent_metrics(t, a, elapsed_ms));
    let mut roles = div().flex().flex_row().gap(px(6.)).flex_wrap().w_full();
    if let Some(a) = a {
        if a.analysts.is_empty() {
            roles = roles.child(empty_state(t, "本次没有可解析的角色报告"));
        }
        for ar in &a.analysts {
            let q = quality_score(&ar.quality);
            let failed = ar.quality == "F";
            roles = roles.child(div().flex().flex_col().gap(px(3.)).w(px(186.)).p(px(7.)).rounded(px(6.)).bg(rgb(t.surface2))
                .border_1().border_color(rgb(if failed { t.warn } else { t.border_soft }))
                .child(div().flex().flex_row().items_center().justify_between().gap(px(6.))
                    .child(div().text_size(px(11.5)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).child(ar.title.clone()))
                    .child(tag(t, if failed { "失败" } else { ar.stance.label() }, if failed { t.warn } else { match ar.stance { vernier_core::domain::Stance::Bullish => t.up, vernier_core::domain::Stance::Bearish => t.down, _ => t.muted } })))
                .child(div().flex().flex_row().items_center().gap(px(6.))
                    .child(div().flex_1().h(px(4.)).rounded(px(99.)).bg(rgb(t.surface3)).child(div().h_full().w(gpui::relative((q / 100.0) as f32)).rounded(px(99.)).bg(rgb(if q >= 80.0 { t.good } else if q >= 60.0 { t.warn } else { t.up }))))
                    .child(div().text_size(px(10.)).text_color(rgb(t.muted)).child(format!("{:.0}", q)))));
        }
    } else {
        for (name, detail) in role_preview {
            roles = roles.child(div().flex().flex_col().gap(px(3.)).w(px(186.)).p(px(8.)).rounded(px(7.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                .child(div().flex().flex_row().items_center().justify_between().gap(px(6.))
                    .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(name.clone()))
                    .child(div().w(px(5.)).h(px(5.)).rounded(px(99.)).bg(rgb(t.faint))))
                .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(detail.clone())));
        }
        if role_preview.is_empty() {
            roles = roles.child(empty_state(t, "当前团队尚未选择角色"));
        }
    }
    let roles_count = if let Some(a) = a {
        a.analysts.len()
    } else {
        role_total
    };
    let roles_card = card(t).flex_1().min_w(px(400.))
        .child(section_header(t, "智能体分工", None).child(tag(t, format!("{} 位", roles_count), t.accent)))
        .child(roles);

    let mut vote = div().flex().flex_row().items_center().gap(px(6.)).w_full();
    if let Some(a) = a {
        let (bull, bear, neutral) = stance_counts(a);
        let total = (bull + bear + neutral).max(1) as f32;
        vote = vote
            .child(div().flex().flex_row().h(px(10.)).flex_1().rounded(px(99.)).overflow_hidden().bg(rgb(t.surface3))
                .when(bull > 0, |d| d.child(div().h_full().w(gpui::relative(bull as f32 / total)).bg(rgb(t.up))))
                .when(neutral > 0, |d| d.child(div().h_full().w(gpui::relative(neutral as f32 / total)).bg(rgb(t.muted))))
                .when(bear > 0, |d| d.child(div().h_full().w(gpui::relative(bear as f32 / total)).bg(rgb(t.down)))))
            .child(tag(t, format!("多 {} / 空 {} / 中 {}", bull, bear, neutral), t.accent));
    } else {
        vote = vote.child(div().flex().flex_row().items_center().gap(px(6.)).py(px(6.)).w_full()
            .child(icon(t, Icon::Info, 14.0, t.faint))
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("运行后显示多空投票分布")));
    }
    let vote_card = card(t).child(section_header(t, "投票分布", None).child(tag(t, format!("{role_total} 位{role_unit}"), t.muted))).child(vote);

    let mut cross = div().flex().flex_col().gap(px(4.)).w_full();
    if let Some(a) = a {
        let turns: Vec<&vernier_core::domain::DebateTurn> = a.debate.iter().chain(a.risk_debate.iter()).collect();
        if turns.is_empty() {
            cross = cross.child(empty_state(t, "本次未产生质询记录"));
        } else {
            cross = cross.child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(format!("共 {} 条交叉质询 / 风险发言", turns.len())));
            for d in turns.iter().rev().take(5) {
                cross = cross.child(div().flex().flex_row().items_start().gap(px(5.)).w_full()
                    .child(tag(t, format!("R{}", d.round), t.muted))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(10.5)).line_height(px(15.)).text_color(rgb(t.text)).child(format!("{}：{}", d.speaker, d.content.chars().take(80).collect::<String>()))));
            }
        }
    } else {
        cross = cross.child(div().flex().flex_row().items_center().gap(px(6.)).py(px(6.)).w_full()
            .child(icon(t, Icon::Info, 14.0, t.faint))
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("运行后记录多空辩论与三方风控发言")));
    }
    let cross_card = card(t).child(section_header(t, "交叉质询记录", None).child(tag(t, "阶段 2–5", t.muted))).child(cross);
    div().flex().flex_row().flex_wrap().gap(px(14.)).items_start().w_full()
        .child(metrics_card)
        .child(roles_card)
        .child(div().flex().flex_col().gap(px(14.)).w(px(330.)).flex_none().child(vote_card).child(cross_card))
}

fn analysis_sections(
    t: crate::theme::Theme,
    a: &vernier_core::domain::AgentAnalysis,
    elapsed_ms: Option<u64>,
    role_total: usize,
) -> Div {
    let mut root = div().flex().flex_col().gap(px(14.)).w_full();
    let brand = analysis_mode_brand(a);
    let grade_color = t.risk_color(&a.quality_grade);
    let total = role_total.max(a.analysts.len()).max(a.llm_roles_ok).max(1);
    let head = card(t)
        .child(
            section_header(t, &format!("{} {} · 结论", a.symbol, a.name), None)
                .child(
                    div().flex().flex_row().items_center().gap(px(4.)).flex_wrap()
                        .child(tag(t, format!("{} · {}", a.final_decision.rating, a.final_decision.horizon), t.accent))
                        .child(tag(t, format!("质量 {}", a.quality_grade), grade_color))
                        .child(tag(t, a.mode.clone(), t.muted))
                        .child(tag(t, a.generated_at.clone(), t.muted)),
                ),
        )
        .child(div().flex().flex_row().gap(px(6.)).flex_wrap().w_full()
            .child(stat(t, "最终评级", a.final_decision.rating.clone(), Some(a.final_decision.confidence.clone()), Some(t.accent)))
            .child(stat(t, "周期", a.final_decision.horizon.clone(), None, None))
            .child(stat(t, "分析师", format!("{} 位", a.analysts.len()), Some(format!("质量 {}", a.quality_grade)), Some(grade_color)))
            .child(stat(t, &format!("{brand} 角色"), format!("{}/{}", a.llm_roles_ok, total), None, None)))
        .child(agent_metrics(t, Some(a), elapsed_ms))
        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).child(a.final_decision.summary.clone()))
        .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(a.final_decision.thesis.clone()))
        .when_some(a.llm_note.clone(), |d, n| d.child(banner(t, &format!("综合裁决：{}", n), t.accent)))
        .child({ let mut v = div().flex().flex_row().gap(px(5.)).flex_wrap(); for s in &a.final_decision.strategic_actions { v = v.child(tag(t, s, t.accent)); } v })
        .child({ let mut v = div().flex().flex_row().gap(px(5.)).flex_wrap(); for r in &a.final_decision.risk_alerts { v = v.child(tag(t, r, t.warn)); } v });
    root = root.child(head);

    let mut grid = div().flex().flex_row().gap(px(10.)).flex_wrap().w_full();
    if a.analysts.is_empty() {
        grid = grid.child(empty_state(t, "没有可显示的角色报告（可能全部角色失败，详见质量与记录）"));
    }
    for ar in &a.analysts {
        let stance_color = match ar.stance { vernier_core::domain::Stance::Bullish => t.up, vernier_core::domain::Stance::Bearish => t.down, _ => t.muted };
        let failed = ar.quality == "F";
        let mut pts = div().flex().flex_col().gap(px(3.)).w_full();
        for p in &ar.points {
            pts = pts.child(div().flex().flex_row().items_start().gap(px(5.)).w_full()
                .child(div().mt(px(4.)).w(px(3.)).h(px(3.)).flex_none().rounded(px(99.)).bg(rgb(t.faint)))
                .child(div().flex_1().text_size(px(11.)).text_color(rgb(t.text)).child(p.clone())));
        }
        let mut ev = div().flex().flex_row().gap(px(4.)).flex_wrap();
        for e in ar.evidence.iter().take(3) { ev = ev.child(tag(t, e, t.muted)); }
        grid = grid.child(
            card(t).flex_1().min_w(px(340.)).max_w(px(420.))
                .when(failed, |d| d.border_color(rgb(t.warn)))
                .child(div().flex().flex_row().items_center().justify_between().gap(px(6.)).w_full()
                    .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(ar.title.clone()))
                    .child(div().flex().flex_row().gap(px(4.)).child(tag(t, if failed { "失败" } else { ar.stance.label() }, if failed { t.warn } else { stance_color })).child(tag(t, format!("质量 {}", ar.quality), t.risk_color(&ar.quality)))))
                .child(div().text_size(px(11.5)).text_color(rgb(if failed { t.warn } else { t.muted })).child(ar.summary.clone()))
                .child(pts)
                .when(!ar.evidence.is_empty(), |d| d.child(ev))
                .when(ar.missing_data > 0, |d| d.child(tag(t, format!("数据缺口 {}", ar.missing_data), t.warn))),
        );
    }
    root = root.child(card(t).child(section_header(t, "分析师观点", None).child(tag(t, format!("{} 位", a.analysts.len()), t.accent))).child(grid));

    let mut debate = div().flex().flex_col().gap(px(6.)).w_full();
    for d in &a.debate {
        let c = match d.stance { vernier_core::domain::Stance::Bullish => t.up, vernier_core::domain::Stance::Bearish => t.down, _ => t.muted };
        debate = debate.child(div().flex().flex_row().gap(px(8.)).items_start().w_full().child(tag(t, format!("R{} · {}", d.round, d.speaker), c)).child(div().flex_1().min_w(px(0.)).text_size(px(11.5)).line_height(px(18.)).text_color(rgb(t.text)).child(d.content.clone())));
    }
    let mut risk = div().flex().flex_col().gap(px(6.)).w_full();
    for d in &a.risk_debate {
        let c = match d.stance { vernier_core::domain::Stance::Bullish => t.up, vernier_core::domain::Stance::Bearish => t.down, _ => t.muted };
        risk = risk.child(div().flex().flex_row().gap(px(8.)).items_start().w_full().child(tag(t, &d.speaker, c)).child(div().flex_1().min_w(px(0.)).text_size(px(11.5)).line_height(px(18.)).text_color(rgb(t.text)).child(d.content.clone())));
    }
    root = root.child(div().flex().flex_row().flex_wrap().gap(px(14.)).items_start().w_full()
        .child(card(t).flex_1().min_w(px(380.)).child(section_header(t, "多空辩论", None)).child(debate))
        .child(card(t).flex_1().min_w(px(380.)).child(section_header(t, "三方风控", None)).child(risk)));

    let ver = |title: &str, v: &Option<vernier_core::domain::Verdict>| -> Div {
        let mut c = card(t).flex_1().min_w(px(340.)).child(section_header(t, title, None));
        if let Some(v) = v {
            c = c.child(div().flex().flex_row().items_center().gap(px(6.)).child(tag(t, &v.rating, t.accent)).child(tag(t, &v.confidence, t.muted)))
                .child(div().text_size(px(12.)).text_color(rgb(t.text)).child(v.summary.clone()))
                .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(v.thesis.clone()));
            for s in &v.strategic_actions { c = c.child(div().text_size(px(11.)).text_color(rgb(t.text)).child(format!("▸ {}", s))); }
            for r in &v.risk_alerts { c = c.child(div().text_size(px(11.)).text_color(rgb(t.up)).child(format!("▲ {}", r))); }
        }
        c
    };
    root = root.child(div().flex().flex_row().flex_wrap().gap(px(14.)).items_start().w_full().child(ver("研究经理", &a.research_plan)).child(ver("交易员提案", &a.trader)));
    if !a.quality_notes.is_empty() {
        let mut qn = div().flex().flex_col().gap(px(2.)).w_full();
        for n in &a.quality_notes { qn = qn.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(format!("· {}", n))); }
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
        root = root.child(card(t).child(section_header(t, "工具调用轨迹", Some("真实数据源与阶段状态 · 历史决策反思与知识库片段作为记忆注入")).child(tag(t, format!("{} 步", a.trace.len()), t.accent))).child(rows));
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

impl VernierApp {
    fn page_agents_dsh(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let mut root = div().flex().flex_col().gap(px(14.)).w_full();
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

        let mut controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(div().w(px(120.)).child(self.agents_input.clone()))
            .child(tag(
                t,
                if dsh_model_ready {
                    format!("DSH {model_label}")
                } else {
                    "DSH 模型未就绪".to_string()
                },
                if dsh_model_ready { t.accent } else { t.warn },
            ));
        if let Some(b) = &busy {
            let cancel_requested = b.cancel_requested;
            controls = controls.child(
                btn_icon(
                    t,
                    "ag-dsh-stop",
                    Icon::Stop,
                    if cancel_requested { "取消中…" } else { "停止" },
                    false,
                    cancel_requested,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_stop_team(cx))),
            );
        } else {
            controls = controls.child(
                btn(t, "ag-run", "运行团队分析", true, false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_agents(cx))),
            );
        }
        controls = controls.child(
            chip_btn(t, "ag-dsh-assets", "团队与角色", false)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_open_assets(cx))),
        );
        root = root.child(page_title(t, "多智能体", "DSH 本地团队 · 自定义角色协作（独立开关已开启）", Some(controls)));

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
                        &format!("DSH 本地运行时启动失败：{err}（仅回环监听；不会回退到付费 API）"),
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
                        "DSH 本地运行时未启动；请点击重试启动（不会回退到付费 API）。",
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
        root = root.child(banner(
            t,
            "隐私提示：DSH 团队可通过授权工具读取本地知识库与记忆，相关内容可能随工具结果发送给 DSH 模型；外部资讯与工具结果均视为不可信数据。",
            t.warn,
        ));

        // 自定义团队选择
        let mut selector = card(t).child(
            section_header(t, "自定义团队", Some("运行前按角色 ID 去重并快照；进度分母仅含本次所选角色"))
                .child(tag(t, format!("{} 个团队", teams.len()), t.muted)),
        );
        if teams.is_empty() {
            selector = selector.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .child(div().flex_1().min_w(px(0.)).child(empty_state(t, "暂无团队资产；请到「助理与资产 → 团队」新建自定义团队或重置默认团队。")))
                    .child(
                        btn(t, "ag-dsh-edit-team-empty", "编辑团队资产", true, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.dsh_open_assets(cx))),
                    ),
            );
        } else {
            let mut chips = div().flex().flex_row().items_center().gap(px(5.)).flex_wrap().w_full();
            for team in &teams {
                let id = team.id.clone();
                let name = if team.name.trim().is_empty() { team.id.clone() } else { team.name.clone() };
                let count = dedup_role_count(&team.subagents);
                let active = team.id == selected_team_id;
                chips = chips.child(
                    chip_btn(t, eid(format!("ag-team-{}", team.id)), format!("{name} · {count} 位角色"), active)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.dsh_select_team(id.clone(), cx))),
                );
            }
            selector = selector.child(chips);
        }
        if let Some(team) = &selected_team {
            let name = if team.name.trim().is_empty() { team.id.clone() } else { team.name.clone() };
            let mut info = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .w_full()
                .p(px(8.))
                .rounded(px(8.))
                .bg(rgb(t.surface2))
                .border_1()
                .border_color(rgb(t.border_soft))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .flex_wrap()
                        .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(format!("{name} · {}", team.id)))
                        .child(tag(t, format!("{} 位角色（去重后）", team_roles.len()), t.accent))
                        .child(tag(t, format!("主控工具 {} 项", team.tools.len()), t.muted))
                        .when_some(team.model.clone(), |d, m| d.child(tag(t, format!("主控模型偏好 {m}"), t.muted)))
                        .child(tag(t, format!("主控技能 {} 项", team.skills.len()), t.muted)),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgb(t.muted))
                        .child(format!("主控方法与规则：{}", truncate_ui(&team.body, 160))),
                );
            let mut roles_row = div().flex().flex_row().items_center().gap(px(4.)).flex_wrap().w_full();
            if team_roles.is_empty() {
                roles_row = roles_row.child(tag(t, "未选择角色：请到团队资产中勾选任意子代理角色", t.warn));
            }
            for (id, role_name) in &team_roles {
                let label = if role_name == id { id.clone() } else { format!("{role_name} ({id})") };
                roles_row = roles_row.child(tag(t, label, t.muted));
            }
            info = info.child(roles_row);
            selector = selector.child(info);
        }
        root = root.child(selector);

        // 历史分析（与归档共享 agents.json）
        if !history.is_empty() && busy.is_none() {
            let mut hist = tab_bar(t);
            for (i, h) in history.iter().take(8).enumerate() {
                let a = h.clone();
                let active = analysis
                    .as_ref()
                    .map(|x| x.symbol == h.symbol && x.generated_at == h.generated_at)
                    .unwrap_or(false);
                let label = format!("{} {} · {}", h.symbol, h.name, h.generated_at.get(5..16).unwrap_or(""));
                hist = hist.child(tab_btn(t, eid(format!("ag-hist-{i}")), label, active).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.agents.analysis = Some(a.clone());
                    this.agents.elapsed_ms = None;
                    cx.notify();
                })));
            }
            root = root.child(card(t).child(section_header(t, "历史分析", None).child(tag(t, format!("{} 份", history.len()), t.muted))).child(hist));
        }

        if let Some(b) = &busy {
            let mut live = card(t).child(
                section_header(
                    t,
                    &format!("DSH 团队运行中 · {}", b.symbol),
                    Some("实时子代理进度 / 工具 / 取消；取消或过期结果不归档"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.))
                        .flex_wrap()
                        .child(tag(t, format!("团队 {}", b.team_name), t.accent))
                        .child(tag(
                            t,
                            if b.cancel_requested { "取消中…" } else { "运行中" },
                            if b.cancel_requested { t.warn } else { t.accent },
                        ))
                        .when(b.failed > 0, |d| d.child(tag(t, format!("失败 {}（错误单列）", b.failed), t.up))),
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
                    .child(stat(t, "进度", format!("{}/{}", b.processed, b.roles.len()), Some("终态已处理 / 所选去重角色".into()), None))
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
            if b.roles.is_empty() {
                role_grid = role_grid.child(empty_state(t, "没有角色进度"));
            }
            live = live.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("子代理进度"))
                            .child(tag(t, format!("{} 位角色", b.roles.len()), t.muted)),
                    )
                    .child(role_grid),
            );

            if !b.tools.is_empty() {
                let mut tool_row = div().flex().flex_row().items_center().gap(px(4.)).flex_wrap().w_full()
                    .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child("已调用工具 / 技能："));
                for tool in &b.tools {
                    tool_row = tool_row.child(tag(t, tool.clone(), t.accent));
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
                            .child(format!("{} ({})：{}", role.name, role.id, role.detail.clone().unwrap_or_else(|| "角色失败（未提供原因）".into()))),
                    );
                }
                live = live.child(err_box);
            }

            if !b.answer.trim().is_empty() {
                live = live.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .p(px(9.))
                        .rounded(px(8.))
                        .bg(rgb(t.surface2))
                        .border_1()
                        .border_color(rgb(t.border_soft))
                        .child(markdown_view(t, eid("ag-dsh-live-answer"), b.answer.clone())),
                );
            }
            let recent_trace: Vec<String> = if b.trace.len() > 12 {
                b.trace[b.trace.len() - 12..].to_vec()
            } else {
                b.trace.clone()
            };
            live = live.child(div().flex().flex_col().gap(px(3.)).w_full()
                .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child("实时轨迹（脱敏）"))
                .child(team_trace_box(t, &recent_trace)));
            root = root.child(live);
        } else if analysis.is_none() {
            let role_count = team_roles.len();
            let team_label = selected_team
                .as_ref()
                .map(|x| if x.name.trim().is_empty() { x.id.clone() } else { x.name.clone() })
                .unwrap_or_else(|| "未选择团队".into());
            let onboard = card(t).w_full()
                .child(
                    section_header(t, "DSH 团队协作流程", None).child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.))
                            .flex_wrap()
                            .child(tag(t, format!("{role_count} 位角色"), t.accent))
                            .child(tag(t, format!("{} 个团队可选", teams.len()), t.muted))
                            .child(tag(
                                t,
                                if dsh_model_ready { format!("DSH {model_label} 就绪") } else { "DSH 模型未就绪".into() },
                                if dsh_model_ready { t.good } else { t.warn },
                            )),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .py(px(8.))
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(42.))
                                .h(px(42.))
                                .rounded(px(12.))
                                .bg(linear_gradient(135., linear_color_stop(rgb(t.accent), 0.), linear_color_stop(rgb(t.accent2), 1.)))
                                .text_color(rgb(0xFFFFFF))
                                .child(icon(t, Icon::Users, 20.0, 0xFFFFFF)),
                        )
                        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("选择自定义团队与标的，启动 DSH 本地协作研判"))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(5.))
                                .flex_wrap()
                                .child(tag(t, "所选角色并发分析", t.accent))
                                .child(tag(t, "→", t.muted))
                                .child(tag(t, "主控综合真实完成报告", t.accent))
                                .child(tag(t, "→", t.muted))
                                .child(tag(t, "校验并归档到历史 / 5 日统计", t.accent)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(t.muted))
                                .child(format!(
                                    "当前团队「{team_label}」去重后 {role_count} 位角色；角色失败会显示原因，全部失败不会生成裁决，取消或过期结果不会归档。"
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.))
                                .flex_wrap()
                                .child(btn(t, "ag-example-600519", "分析 600519 贵州茅台", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.agents_input.update(cx, |i, cx| i.set_text("600519", cx));
                                    this.run_agents(cx);
                                })))
                                .child(btn(t, "ag-example-300750", "分析 300750 宁德时代", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.agents_input.update(cx, |i, cx| i.set_text("300750", cx));
                                    this.run_agents(cx);
                                })))
                                .child(btn(t, "ag-example-002594", "分析 002594 比亚迪", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.agents_input.update(cx, |i, cx| i.set_text("002594", cx));
                                    this.run_agents(cx);
                                }))),
                        ),
                );
            root = root.child(onboard);
            let preview: Vec<(String, String)> = team_roles.iter().map(|(id, name)| (name.clone(), id.clone())).collect();
            root = root.child(agent_side_panel(t, None, elapsed_ms, &preview, team_roles.len(), "角色"));
        }

        if busy.is_none() {
            if let Some(a) = &analysis {
                let total = a.analysts.len().max(a.llm_roles_ok).max(1);
                root = root.child(analysis_sections(t, &a, elapsed_ms, total));
            }
        }
        if let Some(p) = &perf {
            root = root.child(performance_section(t, p));
        }
        root
    }

    pub fn page_agents(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme();
        if self.settings.dsh_agent_enabled {
            return self.page_agents_dsh(t, cx);
        }
        let mut root = div().flex().flex_col().gap(px(14.)).w_full();
        let llm_cfg = self.settings.llm_with_proxy();
        let llm_ready = llm_cfg.is_ready();
        let brand = llm_cfg.display_brand();
        let controls = div().flex().flex_row().items_center().gap(px(6.)).flex_wrap()
            .child(div().w(px(120.)).child(self.agents_input.clone()))
            .child(chip_btn(t, "ag-llm", if self.agents.use_llm && llm_ready { format!("{brand} · 开") } else { format!("{brand} · 关") }, self.agents.use_llm && llm_ready).on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.agents.use_llm = !this.agents.use_llm; cx.notify(); })))
            .child(btn(t, "ag-run", if self.agents.running { "协作中…" } else { "运行分析" }, true, self.agents.running).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_agents(cx))));
        root = root.child(page_title(t, "多智能体", "", Some(controls)));
        if let Some(e) = &self.agents.error {
            root = root.child(banner(t, &format!("分析失败：{e}"), t.up));
        }
        if !self.agents.history.is_empty() && !self.agents.running {
            let mut hist = tab_bar(t);
            for (i, h) in self.agents.history.iter().take(8).enumerate() {
                let a = h.clone();
                let active = self.agents.analysis.as_ref().map(|x| x.symbol == h.symbol && x.generated_at == h.generated_at).unwrap_or(false);
                let label = format!("{} {} · {}", h.symbol, h.name, h.generated_at.get(5..16).unwrap_or(""));
                hist = hist.child(tab_btn(t, eid(format!("ag-hist-{i}")), label, active).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| { this.agents.analysis = Some(a.clone()); this.agents.elapsed_ms = None; cx.notify(); })));
            }
            root = root.child(card(t).child(section_header(t, "历史分析", None).child(tag(t, format!("{} 份", self.agents.history.len()), t.muted))).child(hist));
        }
        if self.agents.running {
            root = root.child(
                card(t)
                    .child(empty_state(t, &format!("多智能体正在协作分析 {}…", self.agents.symbol)))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(t.muted))
                            .child(if llm_ready {
                                format!("7 位分析师 → 多空辩论 → 研究经理 → 交易员 → 三方风控 → 组合经理（{brand} 参与）")
                            } else {
                                format!("使用规则引擎逐个分析师计算；{}可启用大模型推理", if llm_cfg.mode == vernier_core::llm::LlmMode::Api { "配置 DeepSeek 后" } else { "显式允许并选择 DSH 模型后" })
                            }),
                    )
                    .child(workflow_strip(t, true)),
            );
        } else if self.agents.analysis.is_none() {
            let onboard = card(t).w_full()
                .child(section_header(t, "投研协作流程", None).child(div().flex().flex_row().items_center().gap(px(5.))
                    .child(tag(t, "7 位分析师", t.accent))
                    .child(tag(t, "6 个阶段", t.muted))
                    .child(tag(t, if llm_ready { format!("{brand} 可用") } else { "规则引擎".into() }, if llm_ready { t.good } else { t.muted }))))
                .child(
                    div().flex().flex_col().items_center().gap(px(8.)).py(px(8.)).w_full()
                        .child(
                            div().flex().items_center().justify_center().w(px(42.)).h(px(42.)).rounded(px(12.))
                                .bg(linear_gradient(135., linear_color_stop(rgb(t.accent), 0.), linear_color_stop(rgb(t.accent2), 1.)))
                                .text_color(rgb(0xFFFFFF)).child(icon(t, Icon::Users, 20.0, 0xFFFFFF)),
                        )
                        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("选择一只标的，启动多智能体协作研判"))
                        .child(workflow_strip(t, false))
                        .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(format!("结果自动保存到历史分析；{}可启用大模型推理。", if llm_cfg.mode == vernier_core::llm::LlmMode::Api { "配置 DeepSeek 后" } else { "显式允许并选择 DSH 模型后" })))
                        .child(div().flex().flex_row().items_center().justify_center().gap(px(6.)).flex_wrap()
                            .child(btn(t, "ag-example-600519", "分析 600519 贵州茅台", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.agents_input.update(cx, |i, cx| i.set_text("600519", cx));
                                this.run_agents(cx);
                            })))
                            .child(btn(t, "ag-example-300750", "分析 300750 宁德时代", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.agents_input.update(cx, |i, cx| i.set_text("300750", cx));
                                this.run_agents(cx);
                            })))
                            .child(btn(t, "ag-example-002594", "分析 002594 比亚迪", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.agents_input.update(cx, |i, cx| i.set_text("002594", cx));
                                this.run_agents(cx);
                            })))),
                );
            root = root.child(onboard);
            let legacy_roles: Vec<(String, String)> = [
                ("技术面分析师", "均线 / 量价 / 指标"),
                ("基本面分析师", "估值 / 盈利 / 成长"),
                ("资金流分析师", "主力净流 / 换手"),
                ("情绪面分析师", "涨停 / 炸板 / 晋级"),
                ("新闻事件分析师", "公告 / 研报 / 快讯"),
                ("政策监管分析师", "行业政策 / 风险"),
                ("风控经理", "仓位 / 止损 / 回撤"),
            ]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
            let legacy_role_total = self
                .agents
                .analysis
                .as_ref()
                .map(|a| a.analysts.len().max(a.llm_roles_ok))
                .unwrap_or(7)
                .max(1);
            root = root.child(agent_side_panel(t, None, self.agents.elapsed_ms, &legacy_roles, legacy_role_total, "分析师"));
        }
        if !llm_ready && !self.agents.running {
            root = root.child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child(format!("提示：{}，多智能体与深度研究会使用规则引擎完成分析。", if llm_cfg.mode == vernier_core::llm::LlmMode::Api { "当前未配置 API Key 或未启用 AI" } else { "当前 DSH 模型未显式允许/选择或未保存" })));
        }
        if !self.agents.running {
            if let Some(a) = self.agents.analysis.clone() {
                let legacy_total = a.analysts.len().max(a.llm_roles_ok).max(1);
                root = root.child(analysis_sections(t, &a, self.agents.elapsed_ms, legacy_total));
            }
        }

        // 绩效
        if let Some(p) = self.agents.perf.clone() {
            root = root.child(performance_section(t, &p));
        }
        root
    }
}
