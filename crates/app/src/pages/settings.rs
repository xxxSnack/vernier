//! 系统设置：左侧分类导航 + 右侧表单（通用/外观/行情/数据/AI/API-MCP/通知/快捷键/隐私/关于）。

use crate::icons::{icon, Icon};
use crate::state::{VernierApp, ConfirmAction, ConfirmDialog, DshProbeStatus};
use crate::widgets::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, ClickEvent, Context, Div, FontWeight, IntoElement, SharedString, Stateful};
use vernier_core::llm::LlmMode;
use vernier_core::signal::Sensitivity;

fn seg_row(t: crate::theme::Theme, label: &str, desc: impl Into<String>, control: impl IntoElement) -> Stateful<Div> {
    div().id(SharedString::from(format!("set-row-{label}"))).flex().flex_row().items_center().justify_between().gap(px(12.)).w_full().px(px(12.)).py(px(9.))
        .rounded(px(8.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
        .child(div().flex().flex_col().gap(px(2.)).flex_1().min_w(px(0.))
            .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(rgb(t.text)).child(label.to_string()))
            .child(div().text_size(px(11.)).line_height(px(16.)).text_color(rgb(t.muted)).child(desc.into())))
        .child(control)
}

fn toggle_row(t: crate::theme::Theme, id: &str, label: &str, desc: impl Into<String>, on: bool) -> Stateful<Div> {
    seg_row(
        t,
        label,
        desc,
        chip_btn(t, eid(id), if on { "已开启" } else { "已关闭" }, on),
    )
}

impl VernierApp {
    pub fn page_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme();
        let mut root = div().flex().flex_col().gap(px(12.)).w_full();
        root = root.child(page_title(t, "系统设置", "", None));

        let tab = self.settings_state.tab.min(9);
        let query = self.settings_search_input.read(cx).text().trim().to_lowercase();
        let cats: [(usize, &str, Icon, &str); 10] = [
            (0, "通用", Icon::Settings, "自动刷新 信号 敏感度 间隔 启动 初始资金 通用"),
            (1, "外观", Icon::Sun, "主题 浅色 深色 跟随系统 涨跌配色 密度 字体 外观"),
            (2, "行情", Icon::Activity, "代理 行情 数据源 连接 健康 缓存"),
            (3, "数据", Icon::Database, "历史 数据库 sqlite 同步 K线 缓存 定时任务 调度"),
            (4, "AI 模型", Icon::Sparkles, "deepseek api key 密钥 模型 连接 测试 明文 dsh 套餐 思考等级 模型列表 独立助手 开关 会话 助理 技能 本地卸载"),
            (5, "API / MCP", Icon::Zap, "api mcp 端口 端点 本地服务"),
            (6, "通知", Icon::Bell, "预警 通知 提醒 价格 涨跌幅 量比 信号"),
            (7, "快捷键", Icon::Keyboard, "快捷键 键盘 搜索 ctrl k 数字 切页"),
            (8, "隐私", Icon::Info, "隐私 本地 数据 清理 缓存 导入 导出 默认"),
            (9, "关于", Icon::Star, "关于 版本 更新 github releases"),
        ];
        let mut nav = div().flex().flex_col().gap(px(2.)).w_full();
        for (id, label, ic, keys) in cats {
            if !query.is_empty() && !format!("{} {}", label, keys).to_lowercase().contains(&query) {
                continue;
            }
            let active = tab == id;
            nav = nav.child(
                div()
                    .id(eid(format!("set-tab-{id}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .relative()
                    .cursor_pointer()
                    .bg(rgb(if active { t.accent_soft } else { t.surface }))
                    .hover(move |s| s.bg(rgb(if active { t.accent_soft } else { t.surface2 })))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.settings_state.tab = id;
                        cx.notify();
                    }))
                    .when(active, |d| d.child(div().absolute().left(px(0.)).top(px(7.)).w(px(3.)).h(px(18.)).rounded(px(99.)).bg(rgb(t.accent))))
                    .child(icon(t, ic, 15.0, if active { t.accent_text } else { t.muted }))
                    .child(div().text_size(px(12.5)).font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(rgb(if active { t.accent_text } else { t.muted })).child(label)),
            );
        }
        let search_box = div().flex().flex_row().items_center().gap(px(6.)).px(px(8.)).h(px(32.)).rounded(px(7.))
            .bg(rgb(t.surface2)).border_1().border_color(rgb(t.border))
            .child(icon(t, Icon::Search, 14.0, t.muted))
            .child(div().flex_1().min_w(px(0.)).child(self.settings_search_input.clone()));
        let nav_card = div().flex().flex_col().gap(px(6.)).w(px(176.)).flex_none().p(px(8.)).rounded(px(10.)).bg(rgb(t.surface)).border_1().border_color(rgb(t.border))
            .child(search_box)
            .child(nav)
            .child(divider(t))
            .child(div().flex().flex_row().items_center().gap(px(5.)).px(px(4.)).pb(px(2.))
                .child(div().w(px(5.)).h(px(5.)).rounded(px(99.)).bg(rgb(t.good)))
                .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("改动自动保存到本地")));

        let search_items: &[(&str, &str, usize)] = &[
            ("通用", "自动刷新间隔", 0),
            ("通用", "信号敏感度（敏感 / 标准 / 严格）", 0),
            ("通用", "启动时自动启动本地 API", 0),
            ("通用", "默认初始资金", 0),
            ("外观", "主题：浅色 / 深色 / 跟随系统", 1),
            ("外观", "主题预览", 1),
            ("外观", "涨跌配色：红涨绿跌 / 绿涨红跌", 1),
            ("外观", "界面密度：紧凑 / 标准 / 舒适", 1),
            ("外观", "字体大小：小 / 中 / 大", 1),
            ("行情", "HTTP 代理", 2),
            ("行情", "数据源健康与延迟", 2),
            ("行情", "行情缓存策略", 2),
            ("数据", "历史 K 线保留天数", 3),
            ("数据", "同步全市场历史 K 线", 3),
            ("数据", "SQLite 行情数据库", 3),
            ("数据", "历史库覆盖与更新时间", 3),
            ("AI 模型", "独立 AI 助手开关（DSH 会话 / 助理技能）", 4),
            ("AI 模型", "API 直连 / DSH 套餐切换", 4),
            ("AI 模型", "API 密钥 / 接口地址 / 模型 / 代理", 4),
            ("AI 模型", "DSH 可执行路径与手动刷新模型", 4),
            ("AI 模型", "独立助手专用 DSH 模型配置（继承 / 独立保存）", 4),
            ("AI 模型", "模型允许开关 / 当前模型 / 思考等级", 4),
            ("AI 模型", "测试连接与耗时", 4),
            ("AI 模型", "API Key 明文存储提示", 4),
            ("API / MCP", "本地 API 端口", 5),
            ("API / MCP", "REST 端点", 5),
            ("API / MCP", "MCP 配置", 5),
            ("API / MCP", "随应用启动", 5),
            ("通知", "通知总开关", 6),
            ("通知", "价格预警提醒", 6),
            ("通知", "涨跌幅 / 量比预警提醒", 6),
            ("通知", "买入信号预警提醒", 6),
            ("通知", "触发弹窗提示", 6),
            ("通知", "预警规则与触发记录", 6),
            ("快捷键", "1–9 / 0 / - / = 页面切换", 7),
            ("快捷键", "Ctrl + K 全局搜索", 7),
            ("快捷键", "回车提交输入", 7),
            ("快捷键", "K 线缩放 / 拖拽 / 双击全屏", 7),
            ("隐私", "数据目录", 8),
            ("隐私", "settings.json 配置文件", 8),
            ("隐私", "API Key 本地明文保存说明", 8),
            ("隐私", "导出设置 JSON", 8),
            ("隐私", "导入设置 JSON", 8),
            ("隐私", "恢复默认设置", 8),
            ("隐私", "清理磁盘缓存", 8),
            ("关于", "当前版本", 9),
            ("关于", "检查更新", 9),
            ("关于", "GitHub Releases", 9),
            ("关于", "开源协议 MIT", 9),
        ];

        let mut content = div().flex().flex_col().gap(px(12.)).flex_1().min_w(px(0.));
        if !query.is_empty() {
            let matches: Vec<&(&str, &str, usize)> = search_items
                .iter()
                .filter(|(cat, item, _)| format!("{} {}", cat, item).to_lowercase().contains(&query))
                .collect();
            let mut list = div().flex().flex_col().gap(px(2.)).w_full();
            if matches.is_empty() {
                list = list.child(empty_state(t, &format!("没有找到与“{}”相关的设置项", query)));
            }
            for (i, (cat, item, tab_id)) in matches.iter().enumerate() {
                let target = *tab_id;
                list = list.child(
                    div().id(eid(format!("set-search-{i}"))).flex().flex_row().items_center().gap(px(10.)).w_full().px(px(10.)).py(px(8.)).rounded(px(7.))
                        .cursor_pointer().when(i % 2 == 1, |d| d.bg(rgb(t.row_alt))).hover(move |s| s.bg(rgb(t.surface2)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.settings_state.tab = target;
                            this.settings_search_input.update(cx, |inp, cx| inp.set_text("", cx));
                            cx.notify();
                        }))
                        .child(tag(t, *cat, t.accent))
                        .child(div().flex_1().text_size(px(12.5)).text_color(rgb(t.text)).child(*item))
                        .child(icon(t, Icon::ChevronRight, 14.0, t.faint)),
                );
            }
            content = content.child(card(t).child(section_header(t, &format!("搜索设置：{} 项匹配", matches.len()), None)).child(list));
            return root.child(div().flex().flex_row().gap(px(12.)).items_start().w_full().child(nav_card).child(content));
        }

        match tab {
            0 => {
                let mut seg = seg_group(t);
                seg = seg
                    .child(seg_btn(t, "set-sens-sensitive", "敏感 5路", self.sensitivity == Sensitivity::Sensitive).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_sensitivity(Sensitivity::Sensitive, cx))))
                    .child(seg_btn(t, "set-sens-standard", "标准 8路", self.sensitivity == Sensitivity::Standard).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_sensitivity(Sensitivity::Standard, cx))))
                    .child(seg_btn(t, "set-sens-strict", "严格 9路", self.sensitivity == Sensitivity::Strict).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_sensitivity(Sensitivity::Strict, cx))));
                let auto_api = self.settings.auto_start_api;
                let general_card = card(t)
                    .child(section_header(t, "通用", None).child(tag(t, "自动保存", t.muted)))
                    .child(div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                        .child(div().w(px(220.)).child(field(t, "自动刷新间隔（秒，0 关闭）", self.refresh_input.clone())))
                        .child(btn_icon(t, "set-conn-save", Icon::Check, "保存", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_connection_settings(cx)))))
                    .child(div().flex().flex_col().gap(px(6.)).w_full()
                        .child(seg_row(t, "信号敏感度", "控制买卖信号路线数量；敏感模式更早触发，严格模式要求更多确认。", seg))
                        .child(toggle_row(t, "set-auto-api", "启动时自动启动本地 API / MCP", "应用启动后自动监听 127.0.0.1 端口，供本地工具与 MCP 调用", auto_api)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.auto_start_api = !this.settings.auto_start_api;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("本地 API 自动启动：{}", if this.settings.auto_start_api { "开启" } else { "关闭" }), cx);
                            })))
                        .child(seg_row(t, "模拟盘初始资金", "用于持仓与交易流水回放；可在导入设置或恢复默认时重置。", tag(t, format!("{:.0} 元", self.settings.initial_cash), t.muted)))
                        .child(seg_row(t, "默认自选股", "首次启动与恢复默认设置时使用；当前自选股可随时在个股页调整。", tag(t, format!("{} 只", self.settings.watchlist.len()), t.accent)))
                        .child(seg_row(t, "界面语言", "当前仅提供简体中文界面。", tag(t, "简体中文", t.muted)))
                        .child(seg_row(t, "时区与时间格式", "交易日历、行情时间与报告时间均按本机时区显示，时钟使用 24 小时制。", tag(t, "本地时区 · 24h", t.muted)))
                        .child(seg_row(t, "交易单位", "回测与交易流水按 A 股规则计算：主板 / 创业板 / 北交所 100 股一手，科创板 200 股起。", tag(t, "100 股/手 · 科创板 200", t.muted)))
                        .child(seg_row(t, "后台刷新范围", "自动刷新时更新当前页面数据源与自选股信号，不阻塞前台交互。", tag(t, "前台优先", t.good))));
                let statuses = if self.source_statuses.is_empty() { self.svc.data_status() } else { self.source_statuses.clone() };
                let ok_src = statuses.iter().any(|s| s.ok);
                let latency = statuses.iter().filter(|s| s.ok).map(|s| s.latency_ms).min().unwrap_or(0);
                let hist = self.history_status.clone();
                let api_port = self.api_info.as_ref().map(|i| i.port).unwrap_or(self.settings.api_port);
                let theme_now = match self.settings.theme.as_str() { "system" => "跟随系统", "dark" => "深色", _ => "浅色" };
                let summary_row = div().flex().flex_row().gap(px(10.)).flex_wrap().w_full()
                    .child(card(t).flex_1().min_w(px(230.))
                        .child(section_header(t, "运行状态", None))
                        .child(kv(t, "行情数据源", if ok_src { if latency > 0 { format!("正常 · {}ms", latency) } else { "正常".into() } } else if statuses.is_empty() { "待检测".into() } else { "异常".into() }, Some(if ok_src { t.good } else { t.warn })))
                        .child(kv(t, "本地 API", format!("127.0.0.1:{} · {}", api_port, if self.service_started { "运行中" } else { "未启动" }), Some(if self.service_started { t.good } else { t.muted })))
                        .child(kv(t, "历史行情库", format!("{} 只 · 最新 {}", hist.stock_count, if hist.latest.is_empty() { "--" } else { &hist.latest }), None))
                        .child(kv(t, "当前主题", theme_now.to_string(), None)))
                    .child(card(t).flex_1().min_w(px(230.))
                        .child(section_header(t, "当前配置", None))
                        .child(kv(t, "常规 AI 后端", {
                            let l = self.settings.llm_with_proxy();
                            if l.is_ready() { format!("{} · {} · {} 已就绪", l.mode.label(), l.short_label(), l.model_label()) } else { format!("{} · 未就绪", l.mode.label()) }
                        }, Some(if self.settings.llm_with_proxy().is_ready() { t.good } else { t.warn })))
                        .child(kv(t, "独立 DSH 助手", {
                            let agent_dsh = self.settings.agent_dsh();
                            let ready = agent_dsh.is_selection_valid();
                            if self.settings.dsh_agent_enabled {
                                if ready { format!("已开启 · 模型 {} 就绪", agent_dsh.selection_label()) } else { "已开启 · 模型未就绪".to_string() }
                            } else if ready {
                                format!("已关闭 · 模型 {} 就绪", agent_dsh.selection_label())
                            } else {
                                "已关闭 · 模型未就绪".to_string()
                            }
                        }, Some(if self.settings.dsh_agent_enabled && self.settings.agent_dsh().is_selection_valid() {
                            t.good
                        } else if self.settings.dsh_agent_enabled {
                            t.warn
                        } else {
                            t.muted
                        })))
                        .child(kv(t, "通知提醒", if self.settings.notifications_enabled { "已开启".into() } else { "已关闭".into() }, Some(if self.settings.notifications_enabled { t.good } else { t.muted })))
                        .child(kv(t, "自动刷新", if self.settings.refresh_secs == 0 { "手动刷新".into() } else { format!("每 {} 秒", self.settings.refresh_secs) }, None))
                        .child(kv(t, "模拟盘初始资金", format!("{:.0} 元", self.settings.initial_cash), None)))
                    .child(card(t).flex_1().min_w(px(230.))
                        .child(section_header(t, "内容统计", None))
                        .child(kv(t, "自选股", format!("{} 只", self.settings.watchlist.len()), None))
                        .child(kv(t, "预警规则", format!("{} 条", self.signal.rules.len()), None))
                        .child(kv(t, "交易流水", format!("{} 笔", self.portfolio.ledger.trades.len()), None))
                        .child(kv(t, "历史分析", format!("{} 份 · AI {} 条", self.agents.history.len(), self.ai.messages.len()), None)));
                content = content.child(div().flex().flex_col().gap(px(10.)).w_full().child(general_card));
                content = content.child(summary_row);
            }
            1 => {
                let dark = self.effective_dark();
                let mode = self.settings.theme.clone();
                let mut theme_seg = seg_group(t);
                theme_seg = theme_seg
                    .child(seg_btn(t, "set-theme-light", "浅色", mode == "light").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_theme_mode("light", cx))))
                    .child(seg_btn(t, "set-theme-dark", "深色", mode == "dark").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_theme_mode("dark", cx))))
                    .child(seg_btn(t, "set-theme-system", "跟随系统", mode == "system").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_theme_mode("system", cx))));
                let red_up = self.settings.red_up;
                let density = self.settings.density.clone();
                let font_scale = self.settings.font_scale.clone();
                let mut color_seg = seg_group(t);
                color_seg = color_seg
                    .child(seg_btn(t, "set-color-red", "红涨绿跌", red_up).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.red_up = true;
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("涨跌配色：红涨绿跌", cx);
                    })))
                    .child(seg_btn(t, "set-color-green", "绿涨红跌", !red_up).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.red_up = false;
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("涨跌配色：绿涨红跌", cx);
                    })));
                let mut density_seg = seg_group(t);
                density_seg = density_seg
                    .child(seg_btn(t, "set-density-compact", "紧凑", density == "compact").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.density = "compact".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("界面密度：紧凑", cx);
                    })))
                    .child(seg_btn(t, "set-density-standard", "标准", density == "standard").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.density = "standard".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("界面密度：标准", cx);
                    })))
                    .child(seg_btn(t, "set-density-comfortable", "舒适", density == "comfortable").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.density = "comfortable".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("界面密度：舒适", cx);
                    })));
                let mut font_seg = seg_group(t);
                font_seg = font_seg
                    .child(seg_btn(t, "set-font-small", "小", font_scale == "small").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.font_scale = "small".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("字体大小：小", cx);
                    })))
                    .child(seg_btn(t, "set-font-medium", "中", font_scale == "medium").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.font_scale = "medium".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("字体大小：中", cx);
                    })))
                    .child(seg_btn(t, "set-font-large", "大", font_scale == "large").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.settings.font_scale = "large".into();
                        this.store.save_settings(&this.settings);
                        this.apply_theme(cx);
                        this.set_toast("字体大小：大", cx);
                    })));
                let themes = [("深色 · 石墨蓝黑", crate::theme::Theme::dark()), ("浅色 · 云灰白卡", crate::theme::Theme::light())];
                let mut previews = div().flex().flex_row().gap(px(10.)).flex_wrap().w_full();
                for (name, th) in themes {
                    previews = previews.child(
                        div().flex().flex_col().gap(px(6.)).w(px(220.)).p(px(8.)).rounded(px(8.)).bg(rgb(th.bg)).border_1().border_color(rgb(t.border))
                            .child(div().flex().flex_row().gap(px(5.)).h(px(54.))
                                .child(div().w(px(54.)).h_full().rounded(px(5.)).bg(rgb(th.surface)))
                                .child(div().flex().flex_col().gap(px(4.)).flex_1()
                                    .child(div().flex().flex_row().gap(px(4.)).h(px(16.)).child(div().flex_1().rounded(px(3.)).bg(rgb(th.accent))).child(div().w(px(28.)).rounded(px(3.)).bg(rgb(th.up))).child(div().w(px(28.)).rounded(px(3.)).bg(rgb(th.down))))
                                    .child(div().h(px(12.)).w_full().rounded(px(3.)).bg(rgb(th.surface)))
                                    .child(div().h(px(12.)).w(gpui::relative(0.7)).rounded(px(3.)).bg(rgb(th.surface2)))))
                            .child(div().text_size(px(11.)).text_color(rgb(th.text)).child(name)),
                    );
                }
                content = content.child(
                    card(t)
                        .child(section_header(t, "外观", None).child(theme_seg))
                        .child(previews)
                        .child(div().flex().flex_col().gap(px(6.)).w_full()
                            .child(seg_row(t, "主题模式", if mode == "system" { "跟随 Windows 应用外观自动切换浅色 / 深色" } else if dark { "当前使用深色主题" } else { "当前使用浅色主题（默认）" }, tag(t, match mode.as_str() { "dark" => "深色", "system" => "跟随系统", _ => "浅色" }, t.accent)))
                            .child(seg_row(t, "涨跌配色", "A 股默认红涨绿跌，可切换为绿涨红跌；同步作用于行情、K 线与图表。", color_seg))
                            .child(seg_row(t, "界面密度", "调整组件圆角与控件间距（gpui-component 控件即时生效）。", density_seg))
                            .child(seg_row(t, "字体大小", "调整正文字号与等宽数字字号（gpui-component 控件即时生效）。", font_seg))
                            .child(seg_row(t, "数字字体", "价格、涨跌幅与指标统一使用等宽字体 JetBrains Mono，避免跳动。", tag(t, "JetBrains Mono", t.muted)))
                            .child(seg_row(t, "排序与对齐", "表格列左对齐、数值右对齐；列表保持固定行高，避免虚拟滚动抖动。", tag(t, "已启用", t.good)))),
                );
            }
            2 => {
                content = content.child(
                    card(t)
                        .child(section_header(t, "行情连接", None))
                        .child(div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                            .child(field(t, "HTTP 代理（留空直连，如 http://127.0.0.1:7890）", self.proxy_input.clone()))
                            .child(btn_icon(t, "set-proxy-save", Icon::Check, "保存", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_connection_settings(cx))))),
                );
                let statuses = if self.source_statuses.is_empty() { self.svc.data_status() } else { self.source_statuses.clone() };
                let mut st_rows = div().flex().flex_col().gap(px(1.)).w_full();
                st_rows = st_rows.child(table_header(t, &[("数据源", 96.0, false), ("能力", 96.0, false), ("状态", 62.0, false), ("延迟ms", 66.0, false), ("最近成功", 144.0, false), ("最近错误", 0.0, true)]));
                for (i, st) in statuses.iter().enumerate() {
                    let cells = vec![
                        Cell::w(&st.name, 96.).bold(),
                        Cell::w(&st.capability, 96.).color(t.muted),
                        Cell::w(if st.ok { "正常" } else if st.last_error.is_empty() { "待探测" } else { "失败" }, 62.).color(if st.ok { t.good } else if st.last_error.is_empty() { t.muted } else { t.up }),
                        Cell::w(format!("{}", st.latency_ms), 66.),
                        Cell::w(if st.last_ok.is_empty() { "--".into() } else { st.last_ok.clone() }, 144.).color(t.muted),
                        Cell::flex(if st.last_error.is_empty() { "--".into() } else { st.last_error.chars().take(64).collect::<String>() }).color(t.muted),
                    ];
                    st_rows = st_rows.child(table_row(t, &cells, i % 2 == 1));
                }
                content = content
                    .child(card(t)
                        .child(section_header(t, "数据源健康", None).child(btn_icon(t, "set-check-sources", Icon::Refresh, if self.settings_state.checking_sources { "检测中…" } else { "检测数据源" }, false, self.settings_state.checking_sources).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.check_sources(cx)))))
                        .when_some(self.settings_state.source_message.clone(), |d, m| d.child(banner(t, &m, t.accent)))
                        .child(st_rows))
                    .child(card(t)
                        .child(section_header(t, "行情缓存与刷新", None).child(tag(t, if self.settings.refresh_secs == 0 { "手动刷新" } else { "自动刷新" }, if self.settings.refresh_secs == 0 { t.warn } else { t.good })))
                        .child(div().flex().flex_col().gap(px(6.)).w_full()
                            .child(seg_row(t, "实时行情刷新", format!("当前每 {} 秒刷新一次；设为 0 仅手动刷新。", self.settings.refresh_secs), tag(t, "保存后生效", t.accent)))
                            .child(seg_row(t, "磁盘缓存", "K 线、F10、快讯、板块等按 TTL 写入本地 SQLite/缓存目录，离线时优先回退缓存。", tag(t, "本地优先", t.good)))
                            .child(seg_row(t, "请求重试", "数据源并行尝试；单源失败自动切换另一源，UI 不展示合成数据。", tag(t, "东财 / 腾讯", t.muted)))),
                );
            }
            3 => {
                let st = self.history_status.clone();
                let total = if st.running { st.total.max(st.done) } else { st.ok.max(st.stock_count) };
                let pct = if st.running && total > 0 {
                    (st.done as f64 / total as f64 * 100.0).min(100.0)
                } else if st.daily_bars > 0 {
                    100.0
                } else {
                    0.0
                };
                content = content.child(
                    card(t)
                        .child(div().flex().flex_row().items_center().justify_between().gap(px(8.)).flex_wrap().w_full()
                            .child(div().flex().flex_row().items_center().gap(px(7.))
                                .child(icon(t, Icon::Database, 15.0, t.accent))
                                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("历史行情数据库")))
                            .child(div().flex().flex_row().items_center().gap(px(6.))
                                .child(tag(t, "SQLite", t.muted))
                                .child(tag(t, if st.running { "同步中" } else { "就绪" }, if st.running { t.warn } else { t.good }))
                                .child(btn_icon(t, "history-sync", Icon::Download, if st.running { "同步中…" } else { "同步历史 K 线" }, false, st.running).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sync_history_now(cx))))))
                        .child(div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                            .child(div().w(px(200.)).child(field(t, "保留天数（30-3650）", self.history_days_input.clone())))
                            .child(btn(t, "history-save-days", "保存", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_history_settings(cx)))))
                        .child(div().flex().flex_row().gap(px(2.)).flex_wrap().w_full()
                            .child(metric(t, "覆盖股票", format!("{}", st.stock_count), None, None))
                            .child(metric(t, "日K记录", format!("{}", st.daily_bars), None, Some(t.good)))
                            .child(metric(t, "起始日", if st.earliest.is_empty() { "--".into() } else { st.earliest.clone() }, None, None))
                            .child(metric(t, "最新日", if st.latest.is_empty() { "--".into() } else { st.latest.clone() }, None, Some(t.accent)))
                            .child(metric(t, "库大小", format!("{:.1} MB", st.size_bytes as f64 / 1_048_576.0), None, None))
                            .child(metric(t, "更新时间", if st.updated_at.len() >= 19 { st.updated_at[11..19].to_string() } else { "--".into() }, None, None)))
                        .child(progress(t, pct, t.accent))
                        .when(st.running || st.failed > 0 || st.daily_bars == 0, |d| {
                            d.child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(st.message.clone()))
                        }),
                );
                let tasks = self.store.schedules();
                let mut sched_list = div().flex().flex_col().gap(px(6.)).w_full();
                for task in &tasks {
                    let id_on = task.id.clone();
                    let id_run = task.id.clone();
                    let running = self.schedule_running.contains(&task.id);
                    let on = task.enabled;
                    let last = if task.last_run_at.is_empty() { "尚未运行".to_string() } else { format!("{} · {} · {}ms", task.last_run_at, if task.last_status == "ok" { "成功" } else { "失败" }, task.last_duration_ms) };
                    let status_color = if task.last_status == "ok" { t.good } else if task.last_status == "error" { t.up } else { t.muted };
                    let detail = if task.last_message.is_empty() { format!("每 {} 分钟 · {}", (task.interval_secs / 60).max(1), last) } else { format!("每 {} 分钟 · {} · {}", (task.interval_secs / 60).max(1), last, task.last_message) };
                    sched_list = sched_list.child(
                        div().flex().flex_row().items_center().justify_between().gap(px(8.)).flex_wrap().w_full().px(px(10.)).py(px(8.)).rounded(px(8.)).bg(rgb(t.surface2)).border_1().border_color(rgb(t.border_soft))
                            .child(div().flex().flex_col().gap(px(2.)).flex_1().min_w(px(260.))
                                .child(div().flex().flex_row().items_center().gap(px(6.)).flex_wrap()
                                    .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(task.name.clone()))
                                    .child(tag(t, task.kind.clone(), t.muted)))
                                .child(div().text_size(px(10.5)).text_color(rgb(status_color)).child(detail)))
                            .child(div().flex().flex_row().items_center().gap(px(5.))
                                .child(chip_btn(t, eid(format!("sched-toggle-{}", task.id)), if on { "已启用" } else { "已停用" }, on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_schedule_task(&id_on, cx))))
                                .child(btn(t, eid(format!("sched-run-{}", task.id)), if running { "运行中…" } else { "立即执行" }, false, running).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.run_schedule_now(&id_run, cx))))),
                    );
                }
                content = content.child(card(t)
                    .child(section_header(t, "定时任务", Some("应用运行期间每 5 秒检查到期任务；结果写入 data/schedules.json")).child(tag(t, format!("{} 项", tasks.len()), t.accent)))
                    .child(sched_list)
                    .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("默认开启「结算历史决策」；复盘刷新与全市场历史同步默认关闭，可按需开启。任务在本地执行，关闭应用后不会触发。")));
                content = content.child(card(t).child(section_header(t, "数据说明", None)).child(div().flex().flex_col().gap(px(6.)).w_full()
                    .child(seg_row(t, "复权方式", "日 K 线使用前复权，回测与指标基于同一份 SQLite 历史数据。", tag(t, "前复权", t.muted)))
                    .child(seg_row(t, "回测数据范围", "回测读取最近 420 个交易日；股票池不足时自动扩充候选池，避免退化为单股买入持有。", tag(t, "真实历史", t.good)))
                    .child(seg_row(t, "数据目录", vernier_core::config::data_dir().to_string_lossy().to_string(), tag(t, "VERNIER_HOME", t.muted)))));
            }
            4 => {
                content = content.child(self.ai_model_settings(t, cx));
            }
            5 => {
                let api = self.api_info.clone().or_else(|| self.store.local_api_info());
                let (port, token, running) = match &api {
                    Some(info) => (info.port, info.token.clone(), self.service_started),
                    None => (self.settings.api_port, "<启动后生成>".to_string(), false),
                };
                let auto_api = self.settings.auto_start_api;
                let endpoints = "GET  /health\nGET  /api/v1/quote?codes=600519,000001\nGET  /api/v1/kline?code=600519&period=daily&limit=250\nGET  /api/v1/intraday?code=600519\nGET  /api/v1/ticks?code=600519&limit=100\nGET  /api/v1/auction?code=600519\nGET  /api/v1/northbound\nGET  /api/v1/margin?code=600519\nGET  /api/v1/f10?code=600519\nGET  /api/v1/pit_financials?code=600519\nGET  /api/v1/market/snapshot?limit=100\nGET  /api/v1/limit_pools\nGET  /api/v1/boards?kind=industry\nGET  /api/v1/flow?code=600519\nGET  /api/v1/lhb\nGET  /api/v1/fast_news\nGET  /api/v1/reports?kind=industry\nGET  /api/v1/factor_lab?code=600519\nGET  /api/v1/factor_eval?horizon=5&liquid_count=20\nGET  /api/v1/factor_research?horizon=5&liquid_count=20\nPOST /api/v1/backtest?strategy=vq01\nPOST /api/v1/walk_forward?strategy=vq01&windows=4\nGET  /api/v1/portfolio_optimize\nGET  /api/v1/schedules\nGET  /api/v1/kb/search?query=茅台\nPOST /api/v1/kb/answer?query=茅台\nPOST /api/v1/screen?strategy=balanced_alpha\nPOST /api/v1/nl_screen?query=...\nPOST /api/v1/ai/test\nPOST /api/v1/ai/chat";
                let mcp = format!("{{\n  \"mcpServers\": {{\n    \"vernier\": {{\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:{port}/mcp\",\n      \"headers\": {{ \"Authorization\": \"Bearer {token}\" }}\n    }}\n  }}\n}}");
                let ep_copy = endpoints.to_string();
                let mcp_copy = mcp.clone();
                content = content.child(card(t)
                    .child(div().flex().flex_row().items_center().justify_between().gap(px(8.)).flex_wrap().w_full()
                        .child(div().flex().flex_row().items_center().gap(px(7.))
                            .child(icon(t, Icon::Zap, 15.0, t.accent))
                            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("本地 API / MCP")))
                        .child(div().flex().flex_row().items_center().gap(px(6.))
                            .child(tag(t, if running { "运行中" } else { "未启动" }, if running { t.good } else { t.warn }))
                            .child(chip_btn(t, "set-api-auto", if auto_api { "随应用启动" } else { "手动启动" }, auto_api).on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.settings.auto_start_api = !this.settings.auto_start_api; this.store.save_settings(&this.settings); cx.notify(); })))
                            .child(btn(t, "set-api-start", if running { "已启动" } else { "启动服务" }, true, running).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_api(cx))))))
                    .child(div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                        .child(div().w(px(140.)).child(field(t, "端口", self.api_port_input.clone())))
                        .child(btn(t, "set-api-save", "保存端口", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_api_port(cx))))
                        .child(tag(t, format!("http://127.0.0.1:{port}"), t.accent)))
                    .child(div().flex().flex_row().gap(px(10.)).flex_wrap().items_start().w_full()
                        .child(div().flex().flex_col().gap(px(6.)).flex_1().min_w(px(420.))
                            .child(div().flex().flex_row().items_center().justify_between().w_full()
                                .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("REST 端点"))
                                .child(btn(t, "set-api-copy-ep", "复制", false, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(ep_copy.clone()));
                                    this.set_toast("已复制 REST 端点", cx);
                                }))))
                            .child(code_block(t, endpoints)))
                        .child(div().flex().flex_col().gap(px(6.)).flex_1().min_w(px(380.))
                            .child(div().flex().flex_row().items_center().justify_between().w_full()
                                .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.muted)).child("MCP 配置"))
                                .child(btn(t, "set-api-copy-mcp", "复制", false, false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(mcp_copy.clone()));
                                    this.set_toast("已复制 MCP 配置", cx);
                                }))))
                            .child(code_block(t, &mcp)))));
            }
            6 => {
                let rules = self.signal.rules.len();
                let events = self.signal.events.len();
                let master = self.settings.notifications_enabled;
                let n_price = self.settings.notify_price;
                let n_ratio = self.settings.notify_ratio;
                let n_signal = self.settings.notify_signal;
                let n_popup = self.settings.notify_popup;
                let webhook_on = self.settings.webhook_enabled;
                let webhook_kind_label = vernier_core::notify::WebhookKind::from_key(&self.settings.webhook_kind).label();
                let webhook_testing = self.settings_state.webhook_testing;
                content = content
                    .child(card(t)
                        .child(section_header(t, "通知与预警", None).child(tag(t, format!("{} 条规则", rules), t.accent)))
                        .child(div().flex().flex_row().gap(px(6.)).flex_wrap().w_full()
                            .child(metric(t, "预警规则", format!("{}", rules), None, None))
                            .child(metric(t, "触发记录", format!("{}", events), None, Some(t.warn))))
                        .child(toggle_row(t, "set-notify-master", "启用通知提醒", "总开关；关闭后预警仍会触发并记录，但不弹出顶部提示。", master)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.notifications_enabled = !this.settings.notifications_enabled;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("通知提醒：{}", if this.settings.notifications_enabled { "开启" } else { "关闭" }), cx);
                            })))
                        .child(toggle_row(t, "set-notify-price", "价格预警（上破 / 下破）", "价格类规则触发时弹出提示。", n_price)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.notify_price = !this.settings.notify_price;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("价格预警提醒：{}", if this.settings.notify_price { "开启" } else { "关闭" }), cx);
                            })))
                        .child(toggle_row(t, "set-notify-ratio", "涨跌幅 / 量比预警", "涨跌幅与量比类规则触发时弹出提示。", n_ratio)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.notify_ratio = !this.settings.notify_ratio;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("涨跌幅 / 量比提醒：{}", if this.settings.notify_ratio { "开启" } else { "关闭" }), cx);
                            })))
                        .child(toggle_row(t, "set-notify-signal", "买入信号类预警", "19 路买入信号路数达到阈值时弹出提示。", n_signal)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.notify_signal = !this.settings.notify_signal;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("信号预警提醒：{}", if this.settings.notify_signal { "开启" } else { "关闭" }), cx);
                            })))
                        .child(toggle_row(t, "set-notify-popup", "触发时弹出顶部提示", "在应用右上角显示本次触发摘要；关闭后仅保留触发记录。", n_popup)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.notify_popup = !this.settings.notify_popup;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("触发弹窗提示：{}", if this.settings.notify_popup { "开启" } else { "关闭" }), cx);
                            })))
                        .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("通知开关只控制触发时是否弹出提示，不影响规则本身与「信号预警」页的触发记录。"))
                        .child(divider(t))
                        .child(div().flex().flex_row().items_center().justify_between().gap(px(8.)).w_full()
                            .child(div().flex().flex_row().items_center().gap(px(7.))
                                .child(icon(t, Icon::Send, 14.0, t.accent))
                                .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("Webhook 推送")))
                            .child(chip_btn(t, "set-webhook-toggle", if webhook_on { "已启用" } else { "未启用" }, webhook_on).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.webhook_enabled = !this.settings.webhook_enabled;
                                this.store.save_settings(&this.settings);
                                this.set_toast(format!("Webhook 推送：{}", if this.settings.webhook_enabled { "开启" } else { "关闭" }), cx);
                            }))))
                        .child(div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                            .child(chip_btn(t, "set-webhook-kind", format!("{webhook_kind_label} ▼"), false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cycle_webhook_kind(cx))))
                            .child(div().flex_1().min_w(px(240.)).child(field(t, "Webhook URL", self.webhook_url_input.clone())))
                            .child(btn(t, "set-webhook-save", "保存", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_webhook_settings(cx))))
                            .child(btn_icon(t, "set-webhook-test", Icon::Zap, if webhook_testing { "发送中…" } else { "测试" }, false, webhook_testing).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_webhook(cx)))))
                        .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("触发记录会异步推送到该地址；飞书/企微/钉钉机器人如启用关键词校验，请将关键词设为 Vernier。"))
                        .when_some(self.settings_state.webhook_message.clone(), |d, m| d.child(banner(t, &m, if m.starts_with("发送成功") { t.good } else { t.up })))
                        .child(btn_icon(t, "set-go-signal", Icon::Bell, "前往信号预警", true, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.navigate(crate::state::Page::Signal, cx)))))
                    .child(card(t).child(section_header(t, "近期触发", None).child(tag(t, format!("{} 条", self.signal.events.len()), t.muted)))
                        .when(self.signal.events.is_empty(), |d| d.child(empty_state(t, "暂无触发记录")))
                        .child({ let mut list = div().flex().flex_col().gap(px(4.)).w_full();
                            for (i, e) in self.signal.events.iter().take(6).enumerate() {
                                list = list.child(div().flex().flex_row().items_center().gap(px(8.)).px(px(8.)).py(px(6.)).rounded(px(6.)).when(i % 2 == 1, |d| d.bg(rgb(t.row_alt)))
                                    .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child(e.time.clone()))
                                    .child(div().flex_1().text_size(px(11.5)).text_color(rgb(t.text)).child(e.message.clone())));
                            }
                            list }));
            }
            7 => {
                let nav_rows: [(&str, &str); 12] = [
                    ("1", "行情总览"),
                    ("2", "个股行情"),
                    ("3", "资讯中心"),
                    ("4", "智能选股"),
                    ("5", "AI 助手"),
                    ("6", "多智能体"),
                    ("7", "深度研究"),
                    ("8", "量化工坊"),
                    ("9", "短线复盘"),
                    ("0", "信号预警"),
                    ("-", "持仓日志"),
                    ("=", "系统设置"),
                ];
                let mut nav_list = div().flex().flex_col().gap(px(1.)).w_full();
                for (i, (k, desc)) in nav_rows.iter().enumerate() {
                    nav_list = nav_list.child(
                        div().flex().flex_row().items_center().gap(px(10.)).px(px(8.)).py(px(6.)).rounded(px(5.)).when(i % 2 == 1, |d| d.bg(rgb(t.row_alt)))
                            .child(div().w(px(120.)).flex_none().child(kbd(t, k)))
                            .child(div().text_size(px(12.)).text_color(rgb(t.text)).child(*desc)),
                    );
                }
                let rows: [(&str, &str); 11] = [
                    ("Ctrl + K", "全局聚焦搜索框，输入代码/名称/拼音后显示候选下拉，回车打开第一条"),
                    ("Enter", "提交当前输入框（搜索、AI 提问、问财选股、回测代码等）"),
                    ("Ctrl + V", "粘贴（支持中文股票名称）"),
                    ("Ctrl + C / Ctrl + X", "复制 / 剪切选中文本"),
                    ("Ctrl + A", "全选输入框内容"),
                    ("← / → / Home / End", "移动光标"),
                    ("Backspace / Delete", "删除字符"),
                    ("滚轮", "在 K 线 / 指数图上缩放可见区间"),
                    ("拖拽图表", "平移历史区间（光标工具下）"),
                    ("双击图表", "全屏 / 退出全屏（光标工具下）"),
                    ("鼠标悬停 K 线", "十字光标 + OHLC 浮窗"),
                ];
                let mut list = div().flex().flex_col().gap(px(1.)).w_full();
                for (i, (k, desc)) in rows.iter().enumerate() {
                    list = list.child(
                        div().flex().flex_row().items_center().gap(px(10.)).px(px(8.)).py(px(6.)).rounded(px(5.)).when(i % 2 == 1, |d| d.bg(rgb(t.row_alt)))
                            .child(div().w(px(150.)).flex_none().child(kbd(t, k)))
                            .child(div().text_size(px(12.)).text_color(rgb(t.text)).child(*desc)),
                    );
                }
                content = content
                    .child(card(t).child(section_header(t, "页面切换快捷键", None).child(tag(t, "1–9 / 0 / - / =", t.accent))).child(nav_list)
                        .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("在输入框中输入数字或符号时不会触发切页；焦点离开输入框后快捷键生效。")))
                    .child(card(t).child(section_header(t, "编辑与图表快捷键", None)).child(list));
            }
            8 => {
                let data_path = vernier_core::config::data_dir().to_string_lossy().to_string();
                let privacy_card = card(t)
                    .child(section_header(t, "隐私与本地数据", None).child(tag(t, "本地优先", t.good)))
                    .child(kv(t, "数据目录", data_path.clone(), None))
                    .child(kv(t, "行情数据库", format!("{}{}", data_path, "\\vernier.db"), None))
                    .child(kv(t, "配置文件", format!("{}{}", data_path, "\\settings.json"), None))
                    .child(kv(t, "API Key 存储", "settings.json 明文保存（界面掩码显示），请勿分享 data 目录或导出文件".into(), Some(t.warn)))
                    .child(divider(t))
                    .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child("除调用公开行情接口与所选 AI 后端（API 直连或 DSH 套餐，仅在模型就绪且启用 AI 功能时）外，数据不会离开本机；本地 API 仅监听 127.0.0.1 并需要 Bearer Token。"))
                    .child(div().flex().flex_row().gap(px(6.)).flex_wrap().w_full()
                        .child(btn_icon(t, "set-export-json", Icon::Download, "导出设置 JSON", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.export_settings_json(cx))))
                        .child(btn_icon(t, "set-import-json", Icon::Upload, "导入设置 JSON", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose_settings_import(cx))))
                        .child(btn_icon(t, "set-reset-default", Icon::Refresh, "恢复默认设置", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_confirm(ConfirmDialog { title: "恢复默认设置".into(), message: "将重置主题、布局偏好、观察列表、AI 与 API 设置；本地行情数据库、交易流水与研究报告不会被删除。".into(), confirm_label: "恢复默认".into(), danger: true, action: ConfirmAction::ResetSettings }, cx))))
                        .child(btn_icon(t, "set-clear-cache", Icon::Database, "清理磁盘缓存", false, false).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            match this.svc.clear_disk_cache() {
                                Ok(n) => this.set_toast(format!("已清理 {n} 条磁盘缓存"), cx),
                                Err(e) => this.set_toast(format!("清理失败：{e}"), cx),
                            }
                        }))));
                let backup_card = card(t)
                    .child(section_header(t, "设置备份格式", None).child(tag(t, "JSON", t.muted)))
                    .child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child("导出文件位于数据目录 exports/ 下，包含 API Key 明文；导入前请确认来源可信。导入后主题、代理、刷新、AI、API 与通知偏好即时生效。"));
                content = content.child(privacy_card).child(backup_card);
            }
            _ => {
                let version = env!("CARGO_PKG_VERSION");
                content = content.child(
                    card(t)
                        .child(section_header(t, "关于与更新", None).child(tag(t, format!("v{version}"), t.accent)))
                        .child(div().flex().flex_row().gap(px(2.)).flex_wrap().w_full()
                            .child(metric(t, "当前版本", format!("v{version}"), None, None))
                            .child(metric(t, "数据目录", vernier_core::config::data_dir().to_string_lossy().to_string(), None, None))
                            .child(metric(t, "开源协议", "MIT", None, None)))
                        .child(div().flex().flex_row().items_center().gap(px(8.)).flex_wrap()
                            .child(btn_icon(t, "about-update", Icon::Refresh, if self.settings_state.update_checking { "检查中…" } else { "检查更新" }, false, self.settings_state.update_checking).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.check_update(cx))))
                            .child(btn_icon(t, "about-release", Icon::External, "GitHub Releases", false, false).on_click(cx.listener(|_this, _: &ClickEvent, _, cx| cx.open_url("https://github.com/yaoyue123/vernier/releases/latest"))))
                            .child(btn(t, "about-design", "设计说明", false, false).on_click(cx.listener(|_this, _: &ClickEvent, _, cx| cx.open_url("https://github.com/yaoyue123/vernier/blob/main/docs/DESIGN.zh-CN.md")))))
                        .when_some(self.settings_state.update_message.clone(), |d, m| d.child(banner(t, &m, if m.starts_with("发现") { t.accent } else { t.good })))
                        .child(divider(t))
                        .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("Vernier·微尔 — 量出零头看清市场。A股智能投研终端，本软件仅供研究学习，不构成投资建议。")),
                );
            }
        }
        root.child(div().flex().flex_row().gap(px(12.)).items_start().w_full().child(nav_card).child(content))
    }

    fn ai_model_settings(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let draft_mode = self.settings_state.draft_llm_mode;
        let unsaved_mode = self.settings.llm.mode != draft_mode;
        let mut mode_seg = seg_group(t);
        mode_seg = mode_seg
            .child(seg_btn(t, "set-llm-mode-api", "API 直连", draft_mode == LlmMode::Api).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_llm_draft_mode(LlmMode::Api, cx))))
            .child(seg_btn(t, "set-llm-mode-dsh", "DSH 套餐", draft_mode == LlmMode::Dsh).on_click(cx.listener(|this, _, _, cx| this.set_llm_draft_mode(LlmMode::Dsh, cx))));

        let switch_card = card(t)
            .child(section_header(t, "模型接入方式", None)
                .child(tag(t, format!("当前生效：{}", self.settings.llm.mode.label()), t.muted))
                .when(unsaved_mode, |d| d.child(tag(t, "未保存", t.warn))))
            .child(seg_row(t, "接入后端", "切换后点击「保存」写入本地设置，并对所有新调用（含多智能体、深度研究与本地 API）生效；未保存前不影响现有配置。两种后端严格隔离，DSH 失败不会回退到付费 API。", mode_seg));

        let mode_panel = match draft_mode {
            LlmMode::Api => self.api_direct_card(t, cx),
            LlmMode::Dsh => self.dsh_subscription_card(t, cx),
        };
        let dsh_agent_card = crate::dsh_ui::render_settings_card(self, t, cx);
        let agent_model_card = self.agent_dsh_model_card(t, cx);

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .w_full()
            .child(dsh_agent_card)
            .child(agent_model_card)
            .child(switch_card)
            .child(mode_panel)
    }

    fn api_direct_card(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let saved = self.settings.llm_with_proxy();
        let api_saved_ready = saved.mode == LlmMode::Api && saved.is_ready();
        let base = self.llm_base_input.read(cx).text();
        let provider = vernier_core::llm::presets().iter().find(|p| p.base_url == base.trim());
        let provider_label = provider.map(|p| p.label).unwrap_or("自定义");
        let mut preset_row = div().flex().flex_row().items_center().gap(px(6.)).flex_wrap().w_full()
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("服务商"));
        for p in vernier_core::llm::presets() {
            let id = p.id;
            let label = p.label;
            let active = provider.is_some_and(|p| p.id == id);
            preset_row = preset_row.child(chip_btn(t, format!("set-llm-preset-{id}"), label, active).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.apply_llm_preset(id, cx))));
        }

        let title = div()
            .flex().flex_row().items_center().gap(px(7.))
            .child(icon(t, Icon::Sparkles, 15.0, t.accent))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child(format!("API 直连 · {provider_label}")));

        let test_btn = btn_icon(t, "set-llm-test", Icon::Zap, if self.settings_state.testing_llm { "测试中…" } else { "测试连接" }, false, self.settings_state.testing_llm)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_llm(cx)));

        let right = div()
            .flex().flex_row().items_center().gap(px(6.))
            .child(tag(t, if api_saved_ready { "已配置" } else { "未配置" }, if api_saved_ready { t.good } else { t.warn }))
            .child(test_btn);

        let header = div().flex().flex_row().items_center().justify_between().w_full().child(title).child(right);

        let key_toggle = chip_btn(t, "set-llm-key-toggle", if self.llm_key_input.read(cx).is_password() { "显示" } else { "隐藏" }, !self.llm_key_input.read(cx).is_password())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.llm_key_input.update(cx, |i, cx| i.toggle_password(cx));
                cx.notify();
            }));
        let key_group = div()
            .flex().flex_row().items_end().gap(px(5.))
            .child(field(t, "API Key（本地明文保存）", self.llm_key_input.clone()))
            .child(key_toggle);

        let save_btn = btn_icon(t, "set-llm-save", Icon::Check, "保存", true, false)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_llm(cx)));

        card(t)
            .child(header)
            .child(preset_row)
            .child(
                div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                    .child(field(t, "Base URL", self.llm_base_input.clone()))
                    .child(key_group)
                    .child(div().w(px(180.)).child(field(t, "模型", self.llm_model_input.clone())))
                    .child(div().w(px(190.)).child(field(t, "备用模型（可选）", self.llm_fallback_input.clone())))
                    .child(div().w(px(160.)).child(field(t, "代理", self.llm_proxy_input.clone())))
                    .child(save_btn),
            )
            .child(banner(t, "支持 OpenAI 兼容服务；主模型失败会按退避重试，再尝试备用模型；本地回环端点（127.0.0.1/localhost）无需 API Key。API Key 以明文保存在本机 settings.json，请勿分享 data 目录、设置导出 JSON 或截图中的 Key。", t.warn))
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("选择预设会填入地址和默认模型。切换地址时会清空草稿中的 Key 和备用模型，点击「保存」后生效。"))
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("「测试连接」使用当前输入发起一次真实请求（可能消耗 API 额度）并显示耗时。"))
            .when_some(self.settings_state.llm_test_result.clone(), |d, r| d.child(banner(t, &format!("连接成功：{}", r), t.good)))
            .when_some(self.settings_state.llm_test_error.clone(), |d, e| d.child(banner(t, &format!("连接失败：{}", e), t.up)))
    }

    fn dsh_subscription_card(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let d = &self.settings_state.dsh_draft;
        let total = d.models.len();
        let allowed_count = d.models.iter().filter(|m| d.is_allowed(&m.provider, &m.model)).count();
        let selected_ok = d.is_selection_valid();
        let selected_key = (d.provider.clone(), d.model.clone());
        let effort = d.reasoning_effort.clone();
        let efforts: Vec<String> = d.selected_model().map(|m| m.supported_efforts.clone()).unwrap_or_default();

        let (status_text, status_color) = match self.settings_state.dsh_probe_status {
            DshProbeStatus::Idle => ("待获取".to_string(), t.muted),
            DshProbeStatus::Discovering => ("获取中…".to_string(), t.accent),
            DshProbeStatus::Ready => (format!("已获取 {} 个模型", total), t.good),
            DshProbeStatus::Failed => ("获取失败".to_string(), t.up),
        };
        let discovering = self.settings_state.dsh_discovering;
        let testing = self.settings_state.testing_llm;

        let mut draft_for_cmp = d.clone();
        draft_for_cmp.executable = self.llm_dsh_exec_input.read(cx).text();
        draft_for_cmp.executable = draft_for_cmp.executable_path();
        let dirty = self.settings.llm.mode != LlmMode::Dsh || draft_for_cmp != self.settings.llm.dsh;

        let title = div()
            .flex().flex_row().items_center().gap(px(7.))
            .child(icon(t, Icon::Sparkles, 15.0, t.accent))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("DSH 套餐"));

        let refresh_btn = btn_icon(t, "set-dsh-refresh", Icon::Refresh, if discovering { "获取中…" } else { "刷新模型" }, false, discovering)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_dsh_discovery(cx)));
        let test_btn = btn_icon(t, "set-dsh-test", Icon::Zap, if testing { "测试中…" } else { "测试连接" }, false, testing)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_llm(cx)));
        let save_btn = btn_icon(t, "set-dsh-save", Icon::Check, "保存配置", true, false)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_llm(cx)));

        let right = div()
            .flex().flex_row().items_center().gap(px(6.)).flex_wrap()
            .child(tag(t, status_text, status_color))
            .child(if dirty { tag(t, "未保存", t.warn) } else { tag(t, "已保存", t.muted) })
            .child(refresh_btn)
            .child(test_btn)
            .child(save_btn);

        let header = div().flex().flex_row().items_center().justify_between().gap(px(8.)).flex_wrap().w_full().child(title).child(right);

        let mut card_el = card(t)
            .child(header)
            .child(
                div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                    .child(div().w(px(320.)).child(field(t, "DSH 程序路径（默认 dsh，留空自动使用 dsh）", self.llm_dsh_exec_input.clone())))
                    .child(tag(t, format!("已允许 {} / 共 {} 个模型", allowed_count, total), if allowed_count > 0 { t.good } else { t.warn })),
            )
            .when_some(self.settings_state.dsh_probe_error.clone(), |d, e| {
                d.child(banner(t, &format!("获取模型列表失败：{e}（已保留原模型列表与允许设置，可重试）"), t.up))
            })
            .when_some(self.settings_state.dsh_notice.clone(), |d, n| {
                let color = if allowed_count == 0 { t.warn } else { t.accent };
                d.child(banner(t, &n, color))
            });

        if total == 0 {
            card_el = card_el.child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child("尚未获取模型列表：点击「刷新模型」手动探测。新发现模型默认停用，需要显式开启「允许」并点击「选择」设为当前模型；不会自动选择或切换。"));
        } else if allowed_count == 0 {
            card_el = card_el.child(banner(t, "所有模型当前均未允许（新模型默认停用）：请至少为一个模型开启「允许」，再点击该行的「选择」设为当前模型后才能保存/测试。", t.warn));
        } else if selected_ok {
            let effort_txt = if effort.is_empty() { "默认".to_string() } else { effort.clone() };
            card_el = card_el.child(seg_row(t, "当前模型", format!("{}/{} · 思考等级 {}", selected_key.0, selected_key.1, effort_txt), tag(t, "当前", t.good)));
        } else {
            card_el = card_el.child(banner(t, "当前未选择有效模型（可能未允许、不在列表或思考等级不支持）；请在下方显式点击「选择」。保存时会清空无效选择，不会自动切换到其他模型。", t.warn));
        }

        if selected_ok {
            let mut effort_row = div().flex().flex_row().items_center().gap(px(6.)).flex_wrap();
            if efforts.is_empty() {
                effort_row = effort_row.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("该模型使用默认思考等级，无需选择"));
            } else {
                for (ei, eff) in efforts.iter().enumerate() {
                    let eff_val = eff.clone();
                    effort_row = effort_row.child(chip_btn(t, eid(format!("dsh-eff-{ei}")), eff.clone(), &effort == eff).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_dsh_draft_effort(&eff_val, cx);
                    })));
                }
            }
            card_el = card_el.child(seg_row(t, "思考等级", "仅列出当前模型支持的等级；切换模型时按目标模型支持值规范化。", effort_row));
        }

        card_el = card_el.child(
            div().flex().flex_row().items_center().justify_between().w_full()
                .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("模型列表"))
                .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("新模型默认停用；显式允许记录在模型暂时消失后仍保留")),
        );

        if total > 0 {
            let mut list = div().id("dsh-model-scroll").flex().flex_col().gap(px(3.)).w_full().h(px(264.)).overflow_y_scroll().track_scroll(&self.dsh_models_scroll);
            list = list.child(
                div().flex().flex_row().items_center().gap(px(8.)).w_full().px(px(8.)).py(px(4.))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("来源 / 模型"))
                    .child(div().w(px(170.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("思考等级选项"))
                    .child(div().w(px(74.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("允许"))
                    .child(div().w(px(92.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("当前")),
            );

            for (i, m) in d.models.iter().enumerate() {
                let provider = m.provider.clone();
                let model_name = m.model.clone();
                let allowed = d.is_allowed(&provider, &model_name);
                let is_selected = allowed && selected_key.0 == provider && selected_key.1 == model_name;
                let eff_label = if m.supported_efforts.is_empty() { "—".to_string() } else { m.supported_efforts.join(" / ") };
                let bg = if is_selected { t.accent_soft } else if i % 2 == 1 { t.row_alt } else { t.surface2 };

                let sel_cell: Div = if allowed {
                    let p2 = provider.clone();
                    let m2 = model_name.clone();
                    let btn = chip_btn(t, eid(format!("dsh-sel-{i}")), if is_selected { "当前" } else { "选择" }, is_selected)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.select_dsh_draft_model(&p2, &m2, cx);
                        }));
                    div().w(px(92.)).child(btn)
                } else {
                    div().w(px(92.)).child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("—"))
                };

                let p_allow = provider.clone();
                let m_allow = model_name.clone();
                let allow_btn = chip_btn(t, eid(format!("dsh-allow-{i}")), if allowed { "已允许" } else { "已停用" }, allowed)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_dsh_model_allowed(&p_allow, &m_allow, cx);
                    }));

                let info_col = div()
                    .flex_1().min_w(px(0.)).flex().flex_col().gap(px(1.))
                    .child(div().text_size(px(12.)).font_weight(if is_selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(rgb(if allowed { t.text } else { t.faint })).child(format!("{provider}/{model_name}")))
                    .child(div().text_size(px(10.)).text_color(rgb(t.faint)).child(format!("来源：{provider}")));

                list = list.child(
                    div().flex().flex_row().items_center().gap(px(8.)).w_full().px(px(8.)).py(px(6.)).rounded(px(6.)).bg(rgb(bg))
                        .child(info_col)
                        .child(div().w(px(170.)).text_size(px(11.)).text_color(rgb(t.muted)).child(eff_label))
                        .child(div().w(px(74.)).child(allow_btn))
                        .child(sel_cell),
                );
            }
            card_el = card_el.child(list);

            let missing_disables = d.allowed.iter().filter(|(_, v)| !**v).filter(|(k, _)| !d.models.iter().any(|m| m.key() == **k)).count();
            if missing_disables > 0 {
                card_el = card_el.child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(format!("已保留 {missing_disables} 条不在当前列表中的停用设置；对应模型重新出现时仍保持停用。")));
            }
        }

        card_el
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(format!("当前生效：{}。「测试连接」会针对上方当前选择发起一次真实 DSH 请求，可能消耗套餐额度/配额；「保存配置」后对所有新调用生效，保存失败不会改变当前生效配置。此卡片只读写 settings.llm.dsh 与旧 DSH 草稿；独立助手未独立保存模型配置时继承该配置，已独立保存时保持独立配置不变。", self.settings.llm.label())))
            .when_some(self.settings_state.llm_test_result.clone(), |d, r| d.child(banner(t, &format!("连接成功：{}", r), t.good)))
            .when_some(self.settings_state.llm_test_error.clone(), |d, e| d.child(banner(t, &format!("连接失败：{}", e), t.up)))
    }

    /// 独立 AI 助手专用 DSH 模型配置：两种接入后端模式下均独立显示，只读写独立草稿与
    /// `settings.dsh_agent_model`，不触碰常规后端选择、API 配置、旧 DSH 配置与旧草稿。
    fn agent_dsh_model_card(&mut self, t: crate::theme::Theme, cx: &mut Context<Self>) -> Div {
        let d = &self.settings_state.agent_dsh_draft;
        let total = d.models.len();
        let allowed_count = d.models.iter().filter(|m| d.is_allowed(&m.provider, &m.model)).count();
        let selected_ok = d.is_selection_valid();
        let selected_key = (d.provider.clone(), d.model.clone());
        let effort = d.reasoning_effort.clone();
        let efforts: Vec<String> = d.selected_model().map(|m| m.supported_efforts.clone()).unwrap_or_default();

        let (status_text, status_color) = match self.settings_state.agent_dsh_probe_status {
            DshProbeStatus::Idle => ("待获取".to_string(), t.muted),
            DshProbeStatus::Discovering => ("获取中…".to_string(), t.accent),
            DshProbeStatus::Ready => (format!("已获取 {} 个模型", total), t.good),
            DshProbeStatus::Failed => ("获取失败".to_string(), t.up),
        };
        let discovering = self.settings_state.agent_dsh_discovering;
        let independent_saved = self.settings.dsh_agent_model.is_some();
        let effective = self.settings.agent_dsh().clone();

        let mut draft_for_cmp = d.clone();
        draft_for_cmp.executable = self.agent_dsh_exec_input.read(cx).text();
        draft_for_cmp.executable = draft_for_cmp.executable_path();
        let dirty = draft_for_cmp != effective;

        let title = div()
            .flex().flex_row().items_center().gap(px(7.))
            .child(icon(t, Icon::Sparkles, 15.0, t.accent))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("独立助手模型配置（DSH）"));

        let refresh_btn = btn_icon(t, "set-agent-dsh-refresh", Icon::Refresh, if discovering { "获取中…" } else { "刷新模型" }, false, discovering)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.start_agent_dsh_discovery(cx)));
        let save_btn = btn_icon(t, "set-agent-dsh-save", Icon::Check, "保存独立模型", true, false)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_agent_dsh_model(cx)));

        let mut right = div()
            .flex().flex_row().items_center().gap(px(6.)).flex_wrap()
            .child(tag(t, status_text, status_color))
            .child(tag(t, if independent_saved { "已独立保存" } else { "继承常规 DSH" }, if independent_saved { t.accent } else { t.muted }))
            .child(if dirty { tag(t, "未保存", t.warn) } else { tag(t, "已同步", t.muted) });
        if independent_saved {
            right = right.child(
                chip_btn(t, "set-agent-dsh-inherit", "恢复继承", false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.reset_agent_dsh_to_inherit(cx))),
            );
        }
        right = right.child(refresh_btn).child(save_btn);
        let header = div().flex().flex_row().items_center().justify_between().gap(px(8.)).flex_wrap().w_full().child(title).child(right);

        let mut card_el = card(t)
            .child(header)
            .child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(
                "仅用于独立 AI 助手（DSH 本地卸载），与「模型接入方式」及旧 DSH 套餐配置/草稿完全隔离：保存只写入 settings.dsh_agent_model，不改变 llm.mode、API Key、旧 DSH 配置或旧草稿，也不需要 API Key；未独立保存时继承常规 DSH 模型。无论当前是普通 API 模式还是 DSH 模式，都可在此独立刷新、允许、选择并保存。",
            ))
            .child(
                div().flex().flex_row().items_end().gap(px(8.)).flex_wrap().w_full()
                    .child(div().w(px(340.)).child(field(t, "独立助手 DSH 程序路径（默认 dsh，留空自动使用 dsh）", self.agent_dsh_exec_input.clone())))
                    .child(tag(t, format!("已允许 {} / 共 {} 个模型", allowed_count, total), if allowed_count > 0 { t.good } else { t.warn })),
            )
            .when_some(self.settings_state.agent_dsh_probe_error.clone(), |d, e| {
                d.child(banner(t, &format!("独立助手获取模型列表失败：{e}（已保留原模型列表与允许设置，可重试）"), t.up))
            })
            .when_some(self.settings_state.agent_dsh_notice.clone(), |d, n| {
                let color = if allowed_count == 0 { t.warn } else { t.accent };
                d.child(banner(t, &n, color))
            });

        if total == 0 {
            card_el = card_el.child(div().text_size(px(11.5)).text_color(rgb(t.muted)).child("独立助手尚未获取模型列表：点击「刷新模型」手动探测。新发现模型默认停用，需要显式开启「允许」并点击「选择」设为当前模型；不会自动选择或切换。"));
        } else if allowed_count == 0 {
            card_el = card_el.child(banner(t, "独立助手的所有模型当前均未允许（新模型默认停用）：请至少为一个模型开启「允许」，再点击该行的「选择」设为当前模型后才能保存。", t.warn));
        } else if selected_ok {
            let effort_txt = if effort.is_empty() { "默认".to_string() } else { effort.clone() };
            card_el = card_el.child(seg_row(t, "独立助手当前模型", format!("{}/{} · 思考等级 {}", selected_key.0, selected_key.1, effort_txt), tag(t, "当前", t.good)));
        } else {
            card_el = card_el.child(banner(t, "独立助手当前未选择有效模型（可能未允许、不在列表或思考等级不支持）；请在下方显式点击「选择」。保存时会清空无效选择，不会自动切换到其他模型。", t.warn));
        }

        if selected_ok {
            let mut effort_row = div().flex().flex_row().items_center().gap(px(6.)).flex_wrap();
            if efforts.is_empty() {
                effort_row = effort_row.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child("该模型使用默认思考等级，无需选择"));
            } else {
                for (ei, eff) in efforts.iter().enumerate() {
                    let eff_val = eff.clone();
                    effort_row = effort_row.child(chip_btn(t, eid(format!("agent-dsh-eff-{ei}")), eff.clone(), &effort == eff).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_agent_dsh_draft_effort(&eff_val, cx);
                    })));
                }
            }
            card_el = card_el.child(seg_row(t, "独立助手思考等级", "仅列出当前模型支持的等级；切换模型时按目标模型支持值规范化。", effort_row));
        }

        card_el = card_el.child(
            div().flex().flex_row().items_center().justify_between().w_full()
                .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(t.text)).child("独立助手模型列表"))
                .child(div().text_size(px(10.5)).text_color(rgb(t.faint)).child("新模型默认停用；显式允许记录在模型暂时消失后仍保留")),
        );

        if total > 0 {
            let mut list = div().id("agent-dsh-model-scroll").flex().flex_col().gap(px(3.)).w_full().h(px(264.)).overflow_y_scroll().track_scroll(&self.agent_dsh_models_scroll);
            list = list.child(
                div().flex().flex_row().items_center().gap(px(8.)).w_full().px(px(8.)).py(px(4.))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("来源 / 模型"))
                    .child(div().w(px(170.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("思考等级选项"))
                    .child(div().w(px(74.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("允许"))
                    .child(div().w(px(92.)).text_size(px(10.5)).text_color(rgb(t.muted)).child("当前")),
            );

            for (i, m) in d.models.iter().enumerate() {
                let provider = m.provider.clone();
                let model_name = m.model.clone();
                let allowed = d.is_allowed(&provider, &model_name);
                let is_selected = allowed && selected_key.0 == provider && selected_key.1 == model_name;
                let eff_label = if m.supported_efforts.is_empty() { "—".to_string() } else { m.supported_efforts.join(" / ") };
                let bg = if is_selected { t.accent_soft } else if i % 2 == 1 { t.row_alt } else { t.surface2 };

                let sel_cell: Div = if allowed {
                    let p2 = provider.clone();
                    let m2 = model_name.clone();
                    let btn = chip_btn(t, eid(format!("agent-dsh-sel-{i}")), if is_selected { "当前" } else { "选择" }, is_selected)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.select_agent_dsh_draft_model(&p2, &m2, cx);
                        }));
                    div().w(px(92.)).child(btn)
                } else {
                    div().w(px(92.)).child(div().text_size(px(11.)).text_color(rgb(t.faint)).child("—"))
                };

                let p_allow = provider.clone();
                let m_allow = model_name.clone();
                let allow_btn = chip_btn(t, eid(format!("agent-dsh-allow-{i}")), if allowed { "已允许" } else { "已停用" }, allowed)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_agent_dsh_model_allowed(&p_allow, &m_allow, cx);
                    }));

                let info_col = div()
                    .flex_1().min_w(px(0.)).flex().flex_col().gap(px(1.))
                    .child(div().text_size(px(12.)).font_weight(if is_selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(rgb(if allowed { t.text } else { t.faint })).child(format!("{provider}/{model_name}")))
                    .child(div().text_size(px(10.)).text_color(rgb(t.faint)).child(format!("来源：{provider}")));

                list = list.child(
                    div().flex().flex_row().items_center().gap(px(8.)).w_full().px(px(8.)).py(px(6.)).rounded(px(6.)).bg(rgb(bg))
                        .child(info_col)
                        .child(div().w(px(170.)).text_size(px(11.)).text_color(rgb(t.muted)).child(eff_label))
                        .child(div().w(px(74.)).child(allow_btn))
                        .child(sel_cell),
                );
            }
            card_el = card_el.child(list);

            let missing_disables = d.allowed.iter().filter(|(_, v)| !**v).filter(|(k, _)| !d.models.iter().any(|m| m.key() == **k)).count();
            if missing_disables > 0 {
                card_el = card_el.child(div().text_size(px(10.5)).text_color(rgb(t.muted)).child(format!("已保留 {missing_disables} 条不在当前列表中的停用设置；对应模型重新出现时仍保持停用。")));
            }
        }

        card_el.child(div().text_size(px(11.)).text_color(rgb(t.muted)).child(format!(
            "独立助手当前生效模型：{}（{}；接入后端 {}）。此卡片保存只更新 settings.dsh_agent_model，不改变 llm.mode、API Key、旧 DSH 配置与旧草稿。知识库与记忆可能随授权工具结果发送给 DSH 模型。",
            self.settings.agent_dsh().selection_label(),
            if self.settings.dsh_agent_model.is_some() { "独立配置" } else { "继承常规 DSH" },
            self.settings.llm.mode.label()
        )))
    }
}
