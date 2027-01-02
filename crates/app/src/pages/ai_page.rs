//! AI 助手（DeepSeek 投研问答）+ 问财（自然语言选股 → 真实数据筛选 + AI 精选）。

use crate::icons::{icon, Icon};
use crate::state::{VernierApp, ConfirmAction, ConfirmDialog, Page};
use crate::widgets::*;
use gpui::prelude::*;
use gpui::{div, linear_color_stop, linear_gradient, px, rgb, ClickEvent, Context, Div, FontWeight};
use vernier_core::llm::LlmMode;
use vernier_core::util::pct;

fn flow_step(t: crate::theme::Theme, idx: &str, title: &str, desc: &str) -> Div {
    div().flex().flex_row().items_center().gap(px(8.)).w_full()
        .child(div().w(px(24.)).h(px(24.)).flex_none().flex().items_center().justify_center().rounded(px(6.)).bg(rgb(t.accent_soft)).border_1().border_color(rgb(t.border)).text_size(px(10.)).font_family("JetBrains Mono").font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.accent_text)).child(idx.to_string()))
        .child(div().flex().flex_col().gap(px(0.)).flex_1().min_w(px(0.))
            .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(title.to_string()))
            .child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(desc.to_string())))
}

impl VernierApp {
    pub fn page_ai(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme();
        let mut root = div().flex().flex_col().gap(px(14.)).w_full();
        let llm = self.settings.llm_with_proxy();
        let brand = llm.display_brand();
        if self.settings.dsh_agent_enabled {
            let assets_mode = self.dsh.is_assets_view();
            let switcher = crate::dsh_ui::render_header_switcher(self, t, cx);
            let right = crate::dsh_ui::render_header_right(self, t, cx);
            let header = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .w_full()
                .mb(px(2.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(14.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(21.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(t.text))
                                .whitespace_nowrap()
                                .child("AI 助手"),
                        )
                        .child(switcher),
                )
                .child(right);
            root = root.child(header);
            if assets_mode {
                let workbench = crate::dsh_ui::render_assets_workbench(self, t, cx);
                return root.child(workbench);
            }
        } else {
            let right = div().flex().flex_row().gap(px(6.))
                .child(btn(t, "ai-export", "导出对话", false, self.ai.messages.is_empty()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.export_chat(cx))))
                .child(btn(t, "ai-clear", "清空对话", false, self.ai.messages.is_empty()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_confirm(ConfirmDialog { title: "清空对话".into(), message: "将删除本地保存的全部 AI 对话记录，无法恢复。".into(), confirm_label: "清空".into(), danger: true, action: ConfirmAction::ClearChat }, cx))));
            root = root.child(page_title(t, "AI 助手", "", Some(right)));
        }
        if !self.settings.dsh_agent_enabled && !llm.is_ready() {
            root = root.child(div().flex().flex_row().items_center().justify_between().gap(px(8.)).w_full().px(px(13.)).py(px(9.)).rounded(px(9.)).bg(rgb(t.surface)).border_1().border_color(rgb(t.warn))
                .child(div().flex().flex_col().gap(px(2.))
                    .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(if llm.mode == LlmMode::Api { "尚未配置 DeepSeek API Key".to_string() } else { "DSH 套餐未配置可用模型（或尚未启用）".to_string() }))
                    .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("配置后可启用 AI 问答、问财选股与多智能体研究；不配置时仍可使用智能选股、回测、信号与复盘等规则功能。")))
                .child(btn(t, "ai-go-settings", format!("去配置 {}", llm.short_label()), true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.settings_state.tab = 4; this.navigate(Page::Settings, cx); }))));
        }

        // 左：独立 DSH 助手（开关开启）/ 旧投研对话（开关关闭，保持原样）
        let chat_card = if self.settings.dsh_agent_enabled {
            crate::dsh_ui::render_chat_card(self, t, cx)
        } else {
        let mut chat_box = div().flex().flex_col().gap(px(8.)).w_full();
        if self.ai.messages.is_empty() {
            chat_box = chat_box.child(
                div().flex().flex_col().items_center().justify_center().gap(px(8.)).w_full().py(px(36.))
                    .child(
                        div().flex().items_center().justify_center().w(px(42.)).h(px(42.)).rounded(px(12.))
                            .bg(linear_gradient(135., linear_color_stop(rgb(t.accent), 0.), linear_color_stop(rgb(t.accent2), 1.)))
                            .text_color(rgb(0xFFFFFF)).text_size(px(19.)).child("✦"),
                    )
                    .child(div().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(format!("{brand} 投研助手")))
                    .when(!llm.is_ready(), |d| d.child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child(if llm.mode == LlmMode::Api { "配置 API Key 后即可提问个股、涨停与主线".to_string() } else { "在设置中显式允许并选择 DSH 模型后即可提问".to_string() }))
                        .child(btn_icon(t, "ai-empty-config", crate::icons::Icon::Sparkles, if llm.mode == LlmMode::Api { "配置 DeepSeek Key" } else { "配置 DSH 模型" }, true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.settings_state.tab = 4; this.navigate(Page::Settings, cx); })))),
            );
        }
        let msg_len = self.ai.messages.len();
        for (mi, m) in self.ai.messages.iter().enumerate() {
            let is_last = mi + 1 == msg_len;
            let is_user = m.role == "user";
            if !is_user && m.content.is_empty() && is_last && self.ai.sending {
                continue;
            }
            if is_user {
                chat_box = chat_box.child(
                    div().flex().flex_col().items_end().gap(px(3.)).w_full()
                        .child(div().text_size(px(9.5)).text_color(rgb(t.faint)).child(m.time.clone()))
                        .child(
                            div().max_w(gpui::relative(0.86)).p(px(10.)).rounded(px(10.)).bg(rgb(t.accent_soft)).border_1().border_color(rgb(t.accent))
                                .text_size(px(12.)).text_color(rgb(t.accent_text)).child(m.content.clone()),
                        ),
                );
            } else {
                let streaming = self.ai.sending && is_last;
                chat_box = chat_box.child(
                    div().flex().flex_row().items_start().gap(px(8.)).w_full()
                        .child(div().flex().items_center().justify_center().w(px(24.)).h(px(24.)).flex_none().rounded(px(7.)).bg(rgb(t.accent_soft)).text_color(rgb(t.accent_text)).text_size(px(10.)).font_weight(FontWeight::BOLD).child("AI"))
                        .child(
                            div().flex().flex_col().gap(px(4.)).flex_1().min_w(px(0.))
                                .child(div().flex().flex_row().items_center().gap(px(6.))
                                    .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.accent_text)).child(brand.clone()))
                                    .child(div().text_size(px(9.5)).text_color(rgb(t.faint)).child(m.time.clone()))
                                    .when(streaming, |d| d.child(div().text_size(px(10.)).text_color(rgb(t.accent)).child("正在生成 ▍"))))
                                .child(div().w_full().min_w(px(0.)).p(px(10.)).rounded(px(10.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                                    .child(markdown_view(t, eid(format!("ai-msg-md-{mi}")), m.content.clone()))),
                        ),
                );
            }
        }
        if self.ai.sending && self.ai.messages.iter().rev().find(|m| m.role == "assistant").map(|m| m.content.is_empty()).unwrap_or(true) {
            let mut sk = div().flex().flex_col().gap(px(6.)).w_full().p(px(10.)).rounded(px(10.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft));
            sk = sk.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("正在读取真实行情与财务数据，流式生成中…"));
            for w in [0.92_f32, 0.78, 0.86, 0.6] {
                sk = sk.child(div().h(px(9.)).w(gpui::relative(w)).rounded(px(99.)).bg(rgb(t.surface3)));
            }
            chat_box = chat_box.child(sk);
        }
        if let Some(e) = &self.ai.error {
            chat_box = chat_box.child(banner(t, &format!("问答失败：{e}"), t.warn));
        }
        let quick = div().flex().flex_row().gap(px(5.)).flex_wrap().w_full()
            .child(chip_btn(t, "ai-q1", "分析 600519", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ai_input.update(cx, |i, cx| i.set_text("分析贵州茅台（600519）的最新行情、技术面、财务、资金流与主要风险", cx));
                this.send_ai(cx);
            })))
            .child(chip_btn(t, "ai-q2", "今日涨停与主线", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ai_input.update(cx, |i, cx| i.set_text("今天涨停梯队、情绪周期和主线板块如何？", cx));
                this.send_ai(cx);
            })))
            .child(chip_btn(t, "ai-q3", "大盘与热点", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.ai_input.update(cx, |i, cx| i.set_text("今天大盘指数、市场情绪、热门板块和快讯要点是什么？", cx));
                this.send_ai(cx);
            })));
        card(t).flex_1().min_w(px(560.)).min_h(px(560.))
            .child(section_header(t, "投研对话", None).child(div().flex().flex_row().items_center().gap(px(5.))
                .child(tag(t, if llm.is_ready() { llm.model_label() } else { if llm.mode == LlmMode::Api { "未配置 Key".into() } else { "DSH 未就绪".into() } }, if llm.is_ready() { t.accent } else { t.warn }))
                .child(tag(t, format!("{} 条消息", self.ai.messages.len()), t.muted))))
            .child(div().flex().flex_col().gap(px(8.)).flex_1().min_h(px(230.))
                .when(self.ai.messages.is_empty(), |d| d.justify_center())
                .child(chat_box))
            .child(divider(t))
            .child(quick)
            .child(div().flex().flex_row().items_center().gap(px(6.)).w_full()
                .child(div().flex_1().child(self.ai_input.clone()))
                .when(self.ai.sending, |d| d.child(btn_icon(t, "ai-stop", crate::icons::Icon::Stop, "停止生成", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop_ai(cx)))))
                .when(!self.ai.sending, |d| d.child(btn(t, "ai-send", "发送", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_ai(cx))))))
        };

        // 右：问财选股
        let mut nl_box = div().flex().flex_col().gap(px(8.)).w_full()
            .child(div().flex().flex_row().items_center().gap(px(6.)).w_full()
                .child(div().flex_1().min_w(px(0.)).child(self.nl_input.clone()))
                .child(btn(t, "nl-run", if self.ai.nl_running { "选股中…" } else { "问财选股" }, true, self.ai.nl_running).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_nl_screen(cx)))));
        if self.ai.nl_plan.is_none() && self.ai.nl_picks.is_empty() && !self.ai.nl_running {
            nl_box = nl_box.child(
                div().flex().flex_col().gap(px(5.)).w_full()
                    .child(chip_btn(t, "nl-ex1", "市盈率低于 20、ROE 大于 10% 的消费股", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.nl_input.update(cx, |i, cx| i.set_text("市盈率低于20、ROE大于10%、市值100亿以上的消费/科技股", cx));
                        this.run_nl_screen(cx);
                    })))
                    .child(chip_btn(t, "nl-ex2", "连续三年 ROE 大于 15% 的医药股", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.nl_input.update(cx, |i, cx| i.set_text("连续三年ROE大于15%的医药股", cx));
                        this.run_nl_screen(cx);
                    })))
                    .child(chip_btn(t, "nl-ex3", "量比放大、换手活跃的强势股", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.nl_input.update(cx, |i, cx| i.set_text("量比放大、换手活跃的强势股", cx));
                        this.run_nl_screen(cx);
                    }))),
            );
        }
        if self.ai.nl_running {
            let mut sk = div().flex().flex_col().gap(px(6.)).w_full().p(px(10.)).rounded(px(10.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft));
            sk = sk.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(format!("正在用 {brand} 解析条件，随后抓取全市场快照并筛选（最长等待 25 秒）…")));
            for w in [0.95_f32, 0.8, 0.65] {
                sk = sk.child(div().h(px(9.)).w(gpui::relative(w)).rounded(px(99.)).bg(rgb(t.surface3)));
            }
            nl_box = nl_box.child(sk);
        }
        if let Some(e) = &self.ai.nl_error {
            nl_box = nl_box.child(banner(t, &format!("问财选股失败：{e}"), t.warn));
        }
        if let Some(plan) = &self.ai.nl_plan {
            let mut kw = div().flex().flex_row().gap(px(4.)).flex_wrap();
            for k in &plan.keywords {
                kw = kw.child(tag(t, k, t.accent));
            }
            nl_box = nl_box.child(
                div().flex().flex_col().gap(px(5.)).p(px(9.)).rounded(px(8.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                    .child(div().text_size(px(11.5)).text_color(rgb(t.text)).child(plan.explanation.clone()))
                    .child(div().flex().flex_row().items_center().gap(px(5.)).flex_wrap()
                        .child(tag(t, format!("策略 {}", plan.strategy_id.clone().unwrap_or_else(|| "默认".into())), t.muted))
                        .when(!plan.keywords.is_empty(), |d| d.child(kw))
                        .child(tag(t, format!("输出 {} 只", plan.max_output.unwrap_or(8)), t.accent))),
            );
        }
        if let Some(sum) = &self.ai.nl_summary {
            nl_box = nl_box.child(
                div().flex().flex_row().items_center().gap(px(2.)).w_full()
                    .child(metric(t, "策略", sum.strategy_name.clone(), None, None))
                    .child(metric(t, "评估", format!("{}", sum.evaluated), None, None))
                    .child(metric(t, "通过", format!("{}", sum.passed_hard), None, None))
                    .child(metric(t, "输出", format!("{}", sum.picks), None, Some(t.accent))),
            );
        }
        if self.ai.nl_picks.is_empty() && self.ai.nl_ran && self.ai.nl_error.is_none() && !self.ai.nl_running {
            nl_box = nl_box.child(empty_state(t, "无符合条件的真实标的"));
        }
        if !self.ai.nl_picks.is_empty() {
            nl_box = nl_box.child(table_header(t, &[("排名", 36.0, false), ("股票", 128.0, false), ("现价", 62.0, false), ("涨跌", 60.0, false), ("评分", 48.0, false), ("行业", 78.0, false), ("逻辑 / AI 点评", 0.0, true)]));
        }
        for p in self.ai.nl_picks.clone() {
            let sym = p.symbol.clone();
            let cells = vec![
                Cell::w(format!("#{}", p.rank), 36.).bold().color(t.accent),
                Cell::w(format!("{} {}", p.symbol, p.name), 128.).bold(),
                Cell::w(format!("{:.2}", p.price), 62.).color(t.change_color(p.change_pct)),
                Cell::w(pct(p.change_pct), 60.).color(t.change_color(p.change_pct)),
                Cell::w(format!("{:.1}", p.final_score), 48.).bold(),
                Cell::w(p.industry.clone(), 78.).color(t.muted),
                Cell::flex(format!("{}{}", p.thesis, if p.llm_thesis.is_empty() { String::new() } else { format!(" ｜ AI：{}", p.llm_thesis) })),
            ];
            nl_box = nl_box.child(table_row_clickable(t, eid(format!("nl-{}", p.symbol)), &cells, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_stock(sym.clone(), cx))));
        }
        let nl_idle = self.ai.nl_plan.is_none() && self.ai.nl_picks.is_empty() && !self.ai.nl_running;
        let nl_card = card(t).w_full()
            .child(section_header(t, "问财选股", None)
                .child(div().flex().flex_row().items_center().gap(px(5.))
                    .when(!self.settings.dsh_agent_enabled, |d| d.child(tag(t, "自然语言选股", t.muted)))
                    .child(chip_btn(t, "nl-ai-toggle", if self.ai.nl_ai_rerank { "AI 精选 · 开" } else { "AI 精选 · 关" }, self.ai.nl_ai_rerank).on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.ai.nl_ai_rerank = !this.ai.nl_ai_rerank; cx.notify(); }))))
            )
            .child(nl_box)
            .when(nl_idle, |d| {
                d.child(divider(t)).child(
                    div().flex().flex_col().gap(px(6.)).w_full()
                        .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("执行链路"))
                        .child(flow_step(t, "01", "解析条件", &format!("{brand} 把自然语言转换为策略、行业与阈值")))
                        .child(flow_step(t, "02", "真实数据硬过滤", "全市场快照 → 9 因子评分 → 风险与集中度扣分"))
                        .child(flow_step(t, "03", "输出与复核", "最多 12 只候选，可点击进入个股 K 线与决策页")),
                )
            });

        // 右栏：问财保持原逻辑；DSH 开启时显示真实 DSH 会话上下文，旧投研上下文仅在旧模式显示。
        let info_card = if self.settings.dsh_agent_enabled {
            crate::dsh_ui::render_context_card(self, t, cx)
        } else {
        let mut source_pills = div().flex().flex_row().gap(px(5.)).flex_wrap().w_full();
        for name in ["实时行情", "历史 K 线", "财务 F10", "资金流向", "龙虎榜", "7x24 快讯", "复盘情绪"] {
            source_pills = source_pills.child(
                div().flex().flex_row().items_center().gap(px(4.)).px(px(7.)).py(px(3.5)).rounded(px(6.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                    .child(div().w(px(5.)).h(px(5.)).rounded(px(99.)).bg(rgb(t.good)).flex_none())
                    .child(div().text_size(px(11.)).text_color(rgb(t.text)).whitespace_nowrap().child(name)),
            );
        }
        let recent_questions: Vec<String> = self.ai.messages.iter().filter(|m| m.role == "user").rev().take(3).map(|m| m.content.clone()).collect();
        let mut q_rows = div().flex().flex_col().gap(px(4.)).w_full();
        if recent_questions.is_empty() {
            q_rows = q_rows.child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("暂无提问，从左侧示例开始。"));
        }
        for (i, q) in recent_questions.iter().enumerate() {
            let text = q.clone();
            q_rows = q_rows.child(
                div().id(eid(format!("ai-recent-{i}"))).flex().flex_row().items_center().gap(px(6.)).w_full().px(px(8.)).py(px(5.5)).rounded(px(6.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                    .cursor_pointer().hover(move |st| st.bg(rgb(t.surface3)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ai_input.update(cx, |inp, inp_cx| inp.set_text(text.clone(), inp_cx));
                        cx.notify();
                    }))
                    .child(icon(t, Icon::Search, 12.0, t.faint))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(11.)).text_color(rgb(t.text)).whitespace_nowrap().overflow_hidden().child(q.chars().take(34).collect::<String>())),
            );
        }
        let msg_count = self.ai.messages.len();
        let char_count: usize = self.ai.messages.iter().map(|m| m.content.chars().count()).sum();
        let info_card = card(t)
            .child(section_header(t, "投研上下文", None).child(div().flex().flex_row().items_center().gap(px(5.))
                .child(tag(t, llm.model_label(), if llm.is_ready() { t.accent } else { t.warn }))
                .child(chip_btn(t, "ai-info-settings", "模型设置", false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.settings_state.tab = 4;
                    this.navigate(Page::Settings, cx);
                })))))
            .child(div().flex().flex_col().gap(px(8.)).w_full()
                .child(div().flex().flex_col().gap(px(5.)).w_full()
                    .child(div().flex().flex_row().items_center().gap(px(5.)).child(icon(t, Icon::Database, 12.0, t.muted)).child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("可引用数据")))
                    .child(source_pills))
                .child(divider(t))
                .child(div().flex().flex_col().gap(px(5.)).w_full()
                    .child(div().flex().flex_row().items_center().gap(px(5.)).child(icon(t, Icon::Clock, 12.0, t.muted)).child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("最近提问")))
                    .child(q_rows))
                .child(divider(t))
                .child(div().flex().flex_row().items_end().gap(px(2.)).w_full()
                    .child(metric(t, "消息", format!("{}", msg_count), None, None))
                    .child(metric(t, "字符", format!("{}", char_count), None, None))
                    .child(metric(t, "状态", if self.ai.sending { "生成中".to_string() } else if llm.is_ready() { "就绪".to_string() } else { "未配置".to_string() }, None, Some(if llm.is_ready() { t.good } else { t.warn })))));
        info_card
        };

        let right_w = if self.settings.dsh_agent_enabled { px(396.) } else { px(448.) };
        let right_col = div().flex().flex_col().gap(px(14.)).w(right_w).flex_none().child(nl_card).child(info_card);
        root.child(
            div()
                .flex()
                .flex_row()
                .when(!self.settings.dsh_agent_enabled, |d| d.flex_wrap())
                .gap(px(14.))
                .items_start()
                .w_full()
                .min_w(px(0.))
                .child(chat_card)
                .child(right_col),
        )
    }
}
